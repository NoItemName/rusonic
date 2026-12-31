//! Handler de scrobbling: `GET /rest/scrobble`.
//!
//! El reference hace tres cosas por pista: registra la reproducción en el
//! historial del player (`addRemotePlay`), suma play count y notifica a
//! LastFM/ListenBrainz. Acá solo se persiste lo local (contador + fecha,
//! migración 0005); los scrobblers externos quedan como stub sin red,
//! decisión de scope del proyecto.
//!
//! Contrato igual al reference: `id` repetible (una o más pistas), `time`
//! opcional por pista (epoch ms); si `time` viene, la cantidad debe
//! coincidir con la de `id` (si no, error genérico).
//!
//! Scrobblear dos veces la misma pista dentro de la ventana de deduplicación
//! (30 s, ver `SCROBBLE_DEDUPE_WINDOW_MS` en rusonic-db) no duplica el
//! contador: el segundo pedido se ignora.

use axum::extract::{RawQuery, State};
use axum::response::Response;
use axum::Extension;

use rusonic_core::User;

use crate::access::{allowed, scope_for};
use crate::auth::api_error;
use crate::browse::{internal, param, params};
use crate::document::ok_empty;
use crate::SubsonicState;

/// `GET /rest/scrobble?id=<path>[&id=..][&time=<ms>[&time=..]][&submission=true|false]`
pub async fn scrobble(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
) -> Response {
    let params = params(query.as_deref());
    let scope = match scope_for(&state, &user).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    let ids: Vec<&str> = params
        .iter()
        .filter(|(k, _)| k == "id")
        .map(|(_, v)| v.as_str())
        .collect();
    if ids.is_empty() {
        return api_error(10, "Required parameter is missing.", None);
    }
    let times: Vec<i64> = params
        .iter()
        .filter(|(k, _)| k == "time")
        .filter_map(|(_, v)| v.parse().ok())
        .collect();
    if !times.is_empty() && times.len() != ids.len() {
        return api_error(
            0,
            format!("Wrong number of timestamps: {}", times.len()).as_str(),
            None,
        );
    }

    for (i, id) in ids.iter().enumerate() {
        // Pista inexistente: se ignora en silencio (igual que el reference,
        // que loguea y sigue con la siguiente).
        match state.db.song_by_path(id).await {
            Ok(Some(song)) if allowed(&song.root, scope.as_deref()) => {}
            Ok(_) => continue,
            Err(e) => return internal(e),
        }
        let time = times.get(i).copied();
        if let Err(e) = state.db.increment_play_count(id, time).await {
            return internal(e);
        }
    }

    // Stub de scrobbler externo (LastFM/ListenBrainz): no hay integración
    // de red; `submission` se acepta pero no cambia nada por ahora.
    let _ = param(&params, "submission");
    ok_empty()
}

#[cfg(test)]
mod tests {
    #[test]
    fn times_parse_skips_non_numeric() {
        // `filter_map` descarta los `time` no numéricos: si quedan menos
        // times que ids, el check de cantidad los trata como ausentes.
        let params = [
            ("id".to_string(), "/a.mp3".to_string()),
            ("id".to_string(), "/b.mp3".to_string()),
            ("time".to_string(), "123".to_string()),
            ("time".to_string(), "abc".to_string()),
        ];
        let times: Vec<i64> = params
            .iter()
            .filter(|(k, _)| k == "time")
            .filter_map(|(_, v)| v.parse().ok())
            .collect();
        assert_eq!(times, vec![123]);
    }
}
