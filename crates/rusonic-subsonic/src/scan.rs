//! Handlers de escaneo: startScan / getScanStatus.

use axum::extract::State;
use axum::response::Response;

use crate::browse::internal;
use crate::document::{ok, Node};
use crate::SubsonicState;

/// `GET /rest/startScan`: dispara un escaneo en background y responde
/// con el estado actual (igual que el reference: scanLibrary() + getScanStatus).
pub async fn start_scan(State(state): State<SubsonicState>) -> Response {
    let scanner = state.scanner.clone();
    // El scan corre en background; el handler responde al instante,
    // como hace el reference con scanLibrary().
    tokio::spawn(async move {
        let _ = scanner.scan().await;
    });
    scan_status_response(&state).await
}

/// `GET /rest/getScanStatus`: estado del último escaneo.
pub async fn get_scan_status(State(state): State<SubsonicState>) -> Response {
    scan_status_response(&state).await
}

/// `scanStatus`, o un error genérico si la DB falla.
async fn scan_status_response(state: &SubsonicState) -> Response {
    match state.scanner.status().await {
        Ok(s) => {
            let status = Node::new()
                .attr("scanning", s.running)
                .attr("count", s.files);
            ok("scanStatus", status)
        }
        Err(e) => {
            eprintln!("rusonic-subsonic: getScanStatus falló: {e}");
            internal(e)
        }
    }
}
