# rusonic: build multi-stage (Fase 6).
#
#   podman build -t localhost/rusonic .
#   podman run --rm --userns=keep-id -p 49260:49260 \
#     -v /ruta/a/music:/var/music:ro \
#     -v /ruta/a/datos:/var/lib/rusonic \
#     localhost/rusonic
#
# OJO: --userns=keep-id es necesario para que el uid del contenedor escriba
# los bind mounts (si no, SQLite falla con "unable to open database file").
# En systemd unit: PodmanArgs=--userns=keep-id.
#
# El usuario del contenedor se crea con el uid indicado en `UID` (build-arg,
# default 1000). Para un host donde el usuario es un uid distinto (ej. media=1010
# en dhost), buildea con `--build-arg UID=1010` para que el uid del contenedor
# coincida con el del host y pueda escribir los bind mounts sin --user 0:0.
#
#   podman build --build-arg UID=1010 -t localhost/rusonic:latest .
#
# Etapa 1: build con cargo (cache de deps por layer separada).
# Etapa 2: runtime mínimo con ffmpeg (transcode) y usuario sin root.
#
# Ojo: `ARG UID` se declara en la etapa runtime (donde se usa). Un ARG de nivel
# superior (antes del primer FROM) NO se propaga a las etapas posteriores.

FROM docker.io/library/rust:1-bookworm AS build
WORKDIR /src

# Manifiestos primero: si solo cambia el código, la layer de deps se reusa.
COPY Cargo.toml Cargo.lock ./
COPY crates/rusonic-core/Cargo.toml crates/rusonic-core/
COPY crates/rusonic-db/Cargo.toml crates/rusonic-db/
COPY crates/rusonic-scanner/Cargo.toml crates/rusonic-scanner/
COPY crates/rusonic-transcode/Cargo.toml crates/rusonic-transcode/
COPY crates/rusonic-subsonic/Cargo.toml crates/rusonic-subsonic/
COPY crates/rusonic-web/Cargo.toml crates/rusonic-web/
COPY crates/rusonic-server/Cargo.toml crates/rusonic-server/

# Dummy build de dependencias (sin código real): cachea `cargo fetch` y la
# compilación de todas las deps externas. Los crates del workspace quedan
# vacíos (lib vacía + bin trivial en server) y se descartan abajo.
RUN for c in rusonic-core rusonic-db rusonic-scanner rusonic-transcode \
         rusonic-subsonic rusonic-web rusonic-server; do \
      mkdir -p crates/$c/src; \
      echo "" > crates/$c/src/lib.rs; \
    done \
    && echo "fn main() {}" > crates/rusonic-server/src/main.rs \
    && cargo build --release --workspace \
    && rm -rf crates/*/src

# Código real.
COPY crates/ crates/
# El COPY deja los .rs con mtime viejo (epoch): cargo cree que los artefactos
# del dummy build siguen vigentes y reutiliza el binario dummy. Touch fuerza
# el rebuild real.
RUN find crates -name '*.rs' -exec touch {} + \
    && cargo build --release -p rusonic-server

# Etapa 2: runtime.
FROM docker.io/library/debian:bookworm-slim
# uid del usuario del contenedor (build-arg, default 1000). Se declara aquí,
# en la etapa que lo usa: un ARG antes del primer FROM no se propaga.
ARG UID=1000
RUN apt-get update \
    && apt-get install -y --no-install-recommends ffmpeg ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid ${UID} rusonic

COPY --from=build /src/target/release/rusonic-server /usr/local/bin/rusonic-server

USER rusonic
WORKDIR /home/rusonic
ENV RUSONIC_LISTEN=0.0.0.0:49260 \
    RUSONIC_DB=/var/lib/rusonic/rusonic.db \
    RUSONIC_MUSIC_DIR=/var/music

EXPOSE 49260
VOLUME /var/lib/rusonic
ENTRYPOINT ["/usr/local/bin/rusonic-server"]