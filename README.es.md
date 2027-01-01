# rusonic

[English](README.md) | **Español**

Servidor de música autoalojado escrito **100% en Rust**.

> **Nota:** este proyecto fue desarrollado con fuerte asistencia de IA
> (Claude, de Anthropic, y el stack de agentes locales descripto en
> [Agradecimientos](#agradecimientos)). Antes de usarlo en serio conviene
> revisar el código y correr las pruebas.

Rusonic es una app binaria nativa escrita de punta a punta en Rust: sin
runtime externos ni dependencias pesadas. Un solo proceso que habla el
protocolo Subsonic y sirve su propia web UI.

## Qué incluye

- **API Subsonic** en XML, JSON y JSONP: navegación por artistas, álbumes y
  carpetas, búsqueda, portadas, playlists, favoritas, ratings, letras y
  streaming. Ver [Conectar un cliente](#conectar-un-cliente-subsonic).
- **Letras** desde, en orden: un archivo lateral junto a la pista (`.lrc`
  o `.txt`), una caché local en la DB, o [LRCLIB](https://lrclib.net) —
  solo cuando un cliente las pide explícitamente, nunca durante los
  escaneos, y respetando los rate limits de LRCLIB (pedidos secuenciales,
  ≥500 ms entre ellos, `Retry-After` honrado). Una respuesta «no
  encontrada» se cachea por 7 días antes de volver a preguntar. Se
  desactiva con `RUSONIC_LRCLIB_ENABLED=false`.
- **Web UI** propia: HTML del lado del servidor con [askama] +
  [htmx], CSS moderno (oklch, container queries, `@layer`), sin
  frameworks ni CDNs. Reproductor con cola y teclas multimedia que sigue
  sonando al navegar, portadas, favoritas, ratings, edición de playlists y
  filtro por carpeta de música.
- **Usuarios** con roles, administrados desde Ajustes, y una clave para apps
  por usuario.
- **Scanner** de una o más carpetas, con lectura de tags vía [lofty] y
  fallback a `ffprobe`. No borra pistas de una carpeta vacía o ilegible
  (puede ser un disco sin montar): las conserva y avisa.
- **Portadas** desde una imagen en la carpeta de la pista o, si no hay,
  la embebida en sus tags, con miniaturas en memoria (32 MiB de caché).
- **Calidad según la conexión:** la web ofrece original, ahorro de datos (Opus
  de 96 kbps) o automática, y la API respeta `maxBitRate`. Convierte con
  ffmpeg; sin ffmpeg se manda siempre el original.
- **SQLite** (WAL) como única fuente de verdad.

## Crates

| Crate | Rol |
|---|---|
| `rusonic-core` | Tipos de dominio puros (sin I/O) |
| `rusonic-db` | sqlx + SQLite: migraciones y repos |
| `rusonic-scanner` | Walk del directorio, lectura de metadata y portadas |
| `rusonic-transcode` | Wrapper de ffmpeg |
| `rusonic-subsonic` | API REST Subsonic (auth, handlers) |
| `rusonic-web` | UI HTML (askama + htmx) |
| `rusonic-server` | Binario: wiring de config + routers |

Dependencias en orden permitido: core ← db ← {scanner, subsonic, web};
core ← transcode ← subsonic; server → todos.

## Uso rápido

```sh
cargo build --release
RUSONIC_MUSIC_DIR=/ruta/a/musica RUSONIC_ADMIN_PASSWORD=una-clave-fuerte \
  target/release/rusonic-server
```

Entrá a `http://localhost:4040` con el usuario `admin` y tocá **Ajustes →
Escanear ahora**: el server no escanea solo al arrancar.

| Variable | Default | |
|---|---|---|
| `RUSONIC_LISTEN` | `0.0.0.0:4040` | Dirección y puerto |
| `RUSONIC_DB` | `$HOME/.local/share/rusonic/rusonic.db` | Archivo SQLite |
| `RUSONIC_MUSIC_DIR` | `$HOME/Music` | Una o más carpetas separadas por `:`; tienen que existir al arrancar |
| `RUSONIC_ADMIN_PASSWORD` | `admin` | Solo se usa al crear el primer usuario |
| `RUSONIC_LRCLIB_ENABLED` | `true` | Traer letras de LRCLIB solo ante pedido explícito de un cliente |

Lo que convierte la web se guarda en `transcodes/`, al lado de la DB, con un
tope de 1 GiB. Se puede borrar: se vuelve a generar.

Deploy: templates de podman (quadlet) y docker compose en `deploy/`.

## Conectar un cliente Subsonic

Poné la URL del server, tu usuario y una de estas credenciales:

- **Tu contraseña.** Sirve con los clientes que la mandan directamente (`p=`,
  también como `enc:<hex>`) o que pasan a ella cuando el server responde el
  error 41.
- **Tu clave para apps,** como contraseña. Hace falta con los clientes que
  solo usan token (`t` + `s`), porque de la contraseña se guarda nada más que
  un hash bcrypt. Se genera y se revoca en **Ajustes → Contraseña y clave para
  apps**. También sirve como `apiKey` de OpenSubsonic.

Las credenciales viajan en cada pedido: usá https fuera de una red de
confianza.

**Calidad:** con `maxBitRate`, lo que supera ese límite se convierte a Opus (en
Ogg), aunque la app no pida un formato; lo demás va sin tocar. Con `format` la
app elige otro (`mp3`, `ogg`, `aac`, `m4a`, `flac`, `wav`), y con `format=raw`
recibe siempre el original. `download` ignora `maxBitRate`.

**Límites:** no se pueden crear ni editar usuarios por la API.

## Desarrollo

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo llvm-cov --workspace --fail-under-lines 95
```

## Agradecimientos

Rusonic no sería posible sin las herramientas —libres y abiertas, en su
mayoría— sobre las que se apoya. Muchas gracias:

- **[LRCLIB](https://lrclib.net):** la base de datos abierta y gratuita
  de letras sincronizadas de la que rusonic trae las letras que no están
  en tu disco (con caché local, solo bajo pedido explícito y respetando
  sus rate limits). Un servicio comunitario mantenido con donaciones:
  si lo usás, considerá apoyar al proyecto.
- **Claude (Anthropic):** la asistencia de IA con la que se desarrolló
  buena parte de rusonic desde sus inicios.
- **[OpenCode](https://opencode.ai):** el harness de agentes con el que
  se desarrolla rusonic — orquesta modelos, herramientas y subagentes
  desde la terminal.
- **[Strata](https://github.com/niko1221/strata):** el servidor local
  de inferencia sobre el que corren los modelos de este entorno de
  desarrollo, en la propia máquina, sin depender de APIs de terceros.
- **[Qwen](https://github.com/QwenLM/Qwen):** los modelos abiertos de la
  familia Qwen (acá, Qwen4-35B-A3B en local vía Strata) que sostienen a
  los subagentes de exploración, verificación y pruebas.
- **Muse Ember:** el modelo de agente que, dentro de OpenCode, orquestó
  el trabajo e implementó buena parte del código — incluida la
  integración con LRCLIB — delegando el trabajo pesado en los modelos
  locales.

A todos ellos, gracias: sin estas herramientas, este proyecto
simplemente no existiría.

[askama]: https://github.com/askama-rs/askama
[htmx]: https://htmx.org
[lofty]: https://github.com/Serial-ATA/lofty-rs
