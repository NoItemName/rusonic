//! Resolución de la letra de una pista, en orden:
//! 1. archivo local junto al audio (`.lrc`/`.txt`),
//! 2. caché en la DB de una consulta anterior a LRCLIB,
//! 3. LRCLIB — solo acá, solo porque un cliente la pidió ahora, y solo
//!    si no hay nada cacheado vigente. El resultado (también el 404)
//!    queda guardado para no volver a la API.
//!
//! Una negativa 404 vence a los 7 días: LRCLIB puede conseguir la letra
//! después (su servicio de fondo la busca). Un error de red o de
//! rate-limit no se cachea nunca.

use std::time::{SystemTime, UNIX_EPOCH};

use rusonic_core::{CoreError, MediaFile};
use rusonic_db::{CachedLyrics, LyricsStatus};

use crate::lrclib::{FetchOutcome, LrclibLyrics, LyricsQuery};
use crate::lyrics::{local, LyricsContent};
use crate::SubsonicState;

/// Cuánto dura una negativa (404) antes de volver a preguntar a LRCLIB.
pub(crate) const NEGATIVE_TTL_SECS: i64 = 7 * 24 * 60 * 60;

/// Fallas al resolver una letra: las de DB son internas; las del
/// servicio de letras se reportan como no disponible.
#[derive(Debug)]
pub(crate) enum ResolveError {
    Db(CoreError),
    Unavailable,
}

impl From<CoreError> for ResolveError {
    fn from(error: CoreError) -> Self {
        ResolveError::Db(error)
    }
}

pub(crate) async fn resolve_lyrics(
    state: &SubsonicState,
    file: &MediaFile,
) -> Result<LyricsContent, ResolveError> {
    // 1) Archivo local: manda siempre, no toca la DB ni la red.
    let local = local::read_lyrics_file(file)
        .map_err(|e| ResolveError::Db(CoreError::Db(format!("lyrics: {e}"))))?;
    if let Some(local) = local {
        return Ok(local);
    }

    // 2) Caché de una consulta previa.
    if let Some(cached) = state.db.lyrics_by_path(&file.path).await? {
        match cached.status {
            // Encontrada o instrumental: definitivo, se sirve de la DB.
            LyricsStatus::Found | LyricsStatus::Instrumental => {
                return Ok(content_of(&cached));
            }
            // Negativa todavía vigente: vacío sin tocar la API.
            LyricsStatus::NotFound if is_negative_fresh(&cached) => {
                return Ok(LyricsContent::empty());
            }
            // Negativa vencida: se reintenta abajo.
            LyricsStatus::NotFound => {}
        }
    }

    // 3) LRCLIB, solo porque un cliente la está pidiendo explícitamente.
    fetch_and_store(state, file).await
}

/// Consulta a LRCLIB y guarda el resultado (también el 404) en la caché.
async fn fetch_and_store(
    state: &SubsonicState,
    file: &MediaFile,
) -> Result<LyricsContent, ResolveError> {
    if !state.lrclib.is_enabled() {
        return Ok(LyricsContent::empty());
    }
    let Some(query) = LyricsQuery::from_media(file) else {
        // Sin título/artista no hay consulta confiable posible.
        return Ok(LyricsContent::empty());
    };
    let outcome = state
        .lrclib
        .fetch(&query)
        .await
        .map_err(|_| ResolveError::Unavailable)?;
    let cached = match outcome {
        FetchOutcome::Found(record) => cached_from_record(record, unix_now_secs()),
        FetchOutcome::NotFound => CachedLyrics {
            lrclib_id: None,
            status: LyricsStatus::NotFound,
            plain_lyrics: None,
            synced_lyrics: None,
            fetched_at: unix_now_secs(),
        },
    };
    state.db.put_lyrics(&file.path, &cached).await?;
    Ok(content_of(&cached))
}

/// Fila de caché para un registro de LRCLIB. Un registro sin textos y
/// no instrumental no sirve como letra: cuenta como negativa.
fn cached_from_record(record: LrclibLyrics, fetched_at: i64) -> CachedLyrics {
    let status = if record.instrumental {
        LyricsStatus::Instrumental
    } else if record.plain_lyrics.is_some() || record.synced_lyrics.is_some() {
        LyricsStatus::Found
    } else {
        LyricsStatus::NotFound
    };
    CachedLyrics {
        lrclib_id: Some(record.id),
        status,
        plain_lyrics: record.plain_lyrics,
        synced_lyrics: record.synced_lyrics,
        fetched_at,
    }
}

fn content_of(cached: &CachedLyrics) -> LyricsContent {
    LyricsContent {
        plain: cached.plain_lyrics.clone(),
        synced: cached.synced_lyrics.clone(),
    }
}

/// ¿La negativa está dentro de su TTL? Un `fetched_at` futuro (desajuste
/// de reloj) también cuenta como vigente.
fn is_negative_fresh(cached: &CachedLyrics) -> bool {
    unix_now_secs() - cached.fetched_at < NEGATIVE_TTL_SECS
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(plain: Option<&str>, synced: Option<&str>, instrumental: bool) -> LrclibLyrics {
        LrclibLyrics {
            id: 42,
            plain_lyrics: plain.map(str::to_string),
            synced_lyrics: synced.map(str::to_string),
            instrumental,
        }
    }

    #[test]
    fn record_with_text_is_found() {
        let cached = cached_from_record(record(Some("hola"), None, false), 100);
        assert_eq!(cached.status, LyricsStatus::Found);
        assert_eq!(cached.lrclib_id, Some(42));
        assert_eq!(cached.fetched_at, 100);
    }

    #[test]
    fn instrumental_record_is_instrumental_even_without_text() {
        let cached = cached_from_record(record(None, None, true), 100);
        assert_eq!(cached.status, LyricsStatus::Instrumental);
    }

    #[test]
    fn record_without_any_text_counts_as_not_found() {
        let cached = cached_from_record(record(None, None, false), 100);
        assert_eq!(cached.status, LyricsStatus::NotFound);
    }

    fn negative(fetched_at: i64) -> CachedLyrics {
        CachedLyrics {
            lrclib_id: None,
            status: LyricsStatus::NotFound,
            plain_lyrics: None,
            synced_lyrics: None,
            fetched_at,
        }
    }

    #[test]
    fn negative_freshness_uses_the_seven_day_ttl() {
        let now = unix_now_secs();
        assert!(is_negative_fresh(&negative(now)));
        assert!(is_negative_fresh(&negative(now - NEGATIVE_TTL_SECS + 1)));
        assert!(!is_negative_fresh(&negative(now - NEGATIVE_TTL_SECS - 1)));
        assert!(is_negative_fresh(&negative(now + 3600)));
    }
}
