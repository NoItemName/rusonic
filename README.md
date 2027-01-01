# rusonic

**English** | [Español](README.es.md)

Self-hosted music server written **100% in Rust**.

> **Note:** this project was developed with strong AI assistance (Claude,
> by Anthropic, and the local agent stack described in
> [Acknowledgements](#acknowledgements)). Before using it seriously, you
> should review the code and run the tests.

Rusonic is a native binary app written end to end in Rust: no external
runtimes and no heavy dependencies. A single process that speaks the
Subsonic protocol and serves its own web UI.

## What's included

- **Subsonic API** in XML, JSON and JSONP: browsing by artists, albums and
  folders, search, cover art, playlists, favorites, ratings, lyrics and
  streaming. See [Connecting a Subsonic client](#connecting-a-subsonic-client).
- **Lyrics** from, in order: a sidecar file next to the track (`.lrc` or
  `.txt`), a local cache in the database, or [LRCLIB](https://lrclib.net)
  — only when a client explicitly asks for them, never during scans, and
  respecting LRCLIB's rate limits (sequential requests, ≥500 ms apart,
  `Retry-After` honored). A "not found" answer is cached for 7 days
  before asking again. Disable with `RUSONIC_LRCLIB_ENABLED=false`.
- **Own web UI:** server-side HTML with [askama] + [htmx], modern CSS
  (oklch, container queries, `@layer`), no frameworks or CDNs. Player
  with queue and media keys that keeps playing while you browse, cover
  art, favorites, ratings, playlist editing and folder filtering.
- **Users** with roles, managed from Settings, and one app key per user.
- **Scanner** over one or more folders, with tag reading via [lofty] and
  an `ffprobe` fallback. It never deletes tracks from an empty or
  unreadable folder (the disk may simply be unmounted): it keeps them
  and warns you.
- **Cover art** from an image in the track's folder or, failing that, the
  one embedded in its tags, with in-memory thumbnails (32 MiB cache).
- **Per-connection quality:** the web offers original, data-saving (Opus
  at 96 kbps) or automatic, and the API honors `maxBitRate`. Transcoding
  happens with ffmpeg; without ffmpeg the original is always sent.
- **SQLite** (WAL) as the single source of truth.

## Crates

| Crate | Role |
|---|---|
| `rusonic-core` | Pure domain types (no I/O) |
| `rusonic-db` | sqlx + SQLite: migrations and repos |
| `rusonic-scanner` | Directory walk, metadata and cover art reading |
| `rusonic-transcode` | ffmpeg wrapper |
| `rusonic-subsonic` | Subsonic REST API (auth, handlers) |
| `rusonic-web` | HTML UI (askama + htmx) |
| `rusonic-server` | Binary: config wiring + routers |

Dependencies in the allowed order: core <- db <- {scanner, subsonic, web};
core <- transcode <- subsonic; server -> all.

## Quick start

```sh
cargo build --release
RUSONIC_MUSIC_DIR=/path/to/music RUSONIC_ADMIN_PASSWORD=a-strong-password \
  target/release/rusonic-server
```

Open `http://localhost:4040` with the `admin` user and hit **Settings →
Scan now** (UI: *Ajustes → Escanear ahora*): the server does not scan on
startup by itself.

| Variable | Default | |
|---|---|---|
| `RUSONIC_LISTEN` | `0.0.0.0:4040` | Address and port |
| `RUSONIC_DB` | `$HOME/.local/share/rusonic/rusonic.db` | SQLite file |
| `RUSONIC_MUSIC_DIR` | `$HOME/Music` | One or more folders separated by `:`; they must exist at startup |
| `RUSONIC_ADMIN_PASSWORD` | `admin` | Only used when creating the first user |
| `RUSONIC_LRCLIB_ENABLED` | `true` | Fetch lyrics from LRCLIB on explicit client request |

What the web transcodes is stored in `transcodes/`, next to the DB, capped
at 1 GiB. It can be deleted: it gets regenerated.

Deployment: podman (quadlet) templates and docker compose in `deploy/`.

## Connecting a Subsonic client

Enter the server URL, your user and one of these credentials:

- **Your password.** Works with clients that send it directly (`p=`, also
  as `enc:<hex>`) or that fall back to it when the server answers with
  error 41.
- **Your app key,** as the password. Needed by clients that only use
  tokens (`t` + `s`), because only a bcrypt hash of the password is
  stored. It is generated and revoked from **Settings → Password and app
  key** (UI: *Ajustes → Contraseña y clave para apps*). It also works as
  the OpenSubsonic `apiKey`.

Credentials travel with every request: use https outside a trusted
network.

**Quality:** with `maxBitRate`, anything over that limit is converted to
Opus (in Ogg), even if the app didn't ask for a format; everything else
goes out untouched. With `format` the app picks another (`mp3`, `ogg`,
`aac`, `m4a`, `flac`, `wav`), and with `format=raw` it always receives
the original. `download` ignores `maxBitRate`.

**Limits:** users cannot be created or edited through the API.

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo llvm-cov --workspace --fail-under-lines 95
```

## Acknowledgements

Rusonic would not be possible without the tools — free and open source,
for the most part — it stands on. Many thanks to:

- **[LRCLIB](https://lrclib.net):** the open, free database of synced
  lyrics that rusonic fetches lyrics from when they aren't on your disk
  (with a local cache, only on explicit request, honoring its rate
  limits). A community service maintained through donations: if you use
  it, consider supporting the project.
- **Claude (Anthropic):** the AI assistance much of rusonic was developed
  with from its early days.
- **[OpenCode](https://opencode.ai):** the agent harness rusonic is
  developed with — it orchestrates models, tools and subagents from the
  terminal.
- **[Strata](https://github.com/niko1221/strata):** the local inference
  server the models of this development environment run on, on the
  machine itself, without depending on third-party APIs.
- **[Qwen](https://github.com/QwenLM/Qwen):** the open models of the Qwen
  family (here, Qwen4-35B-A3B locally via Strata) that power the
  exploration, verification and testing subagents.
- **Muse Ember:** the agent model that, inside OpenCode, orchestrated
  the work and implemented much of the code — including the LRCLIB
  integration — delegating the heavy lifting to the local models.

To all of them, thank you: without these tools, this project simply
would not exist.

[askama]: https://github.com/askama-rs/askama
[htmx]: https://htmx.org
[lofty]: https://github.com/Serial-ATA/lofty-rs
