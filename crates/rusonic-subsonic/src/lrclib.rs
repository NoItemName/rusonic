//! Cliente de LRCLIB (https://lrclib.net/docs), la API de letras de la
//! comunidad lrclib.net. Sin API key: cliente anónimo identificado, como
//! permite la documentación para uso normal.
//!
//! Reglas de la API que este cliente cumple siempre:
//! - `User-Agent` con nombre, versión y link del proyecto
//!   (`rusonic/<versión> (https://github.com/NoItemName/rusonic)`), en
//!   todos los pedidos.
//! - Pedidos secuenciales: un lock global serializa todo fetch, y entre
//!   un pedido y el siguiente pasan al menos 500 ms (la doc pide
//!   200–500 ms de demora explícita).
//! - `429`/`503`: se honra `Retry-After` (con el default de la doc si
//!   falta) más un jitter de hasta el 30 %, con un máximo de 3 intentos.
//!   Agotados los reintentos se devuelve error, nunca se insiste.
//! - Cada pedido espera como máximo 10 s; un timeout es error, no se
//!   cachea nada.
//!
//! Solo se lo llama bajo pedido explícito de un cliente; jamás en
//! escaneos ni en background (ver `lyrics::resolve`).
//!
//! Gracias al proyecto LRCLIB por el servicio abierto: sin esa base de
//! datos comunitaria, las letras en rusonic serían solo las de disco.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use rand::Rng;
use rusonic_core::MediaFile;
use tokio::sync::Mutex;

/// Base de la API v1.
pub const DEFAULT_BASE_URL: &str = "https://lrclib.net";
/// Demora mínima entre pedidos (techo del rango 200–500 ms de la doc).
pub const DEFAULT_MIN_INTERVAL: Duration = Duration::from_millis(500);
/// Intentos totales por búsqueda: el primero más dos reintentos.
const MAX_ATTEMPTS: usize = 3;
/// Timeout de cada pedido HTTP.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Timeout de conexión de cada pedido HTTP.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// `User-Agent` que nos identifica ante LRCLIB, tal como pide la doc:
/// nombre/versión + link al proyecto.
pub fn user_agent() -> String {
    format!(
        "rusonic/{} (https://github.com/NoItemName/rusonic)",
        env!("CARGO_PKG_VERSION")
    )
}

/// Parámetros de `GET /api/get` para una pista de la biblioteca.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricsQuery {
    pub track_name: String,
    pub artist_name: String,
    pub album_name: Option<String>,
    /// Segundos, ya validados al rango 1..=3600 que exige la API.
    pub duration_secs: Option<u64>,
}

impl LyricsQuery {
    /// Arma la consulta desde los tags de una pista. `None` si falta el
    /// título o el artista ( `/api/get` los exige a ambos; sin artista no
    /// hay match confiable y no se molesta a la API).
    pub fn from_media(file: &MediaFile) -> Option<Self> {
        let track_name = file.title.trim().to_string();
        if track_name.is_empty() {
            return None;
        }
        let artist_name = [file.artist.as_deref(), file.album_artist.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|artist| !artist.is_empty())?
            .to_string();
        let album_name = file
            .album
            .as_deref()
            .map(str::trim)
            .filter(|album| !album.is_empty())
            .map(str::to_string);
        // LRCLIB solo matchea con la duración exacta (±2 s) y valida el
        // rango 1..=3600: fuera de rango se omite el parámetro.
        let duration_secs = file
            .duration_ms
            .map(|ms| (ms + 500) / 1000)
            .filter(|secs| (1..=3600).contains(secs));
        Some(Self {
            track_name,
            artist_name,
            album_name,
            duration_secs,
        })
    }
}

/// Registro de letras tal como lo devuelve LRCLIB, ya normalizado
/// (textos vacíos pasan a `None`). El `lyricsfile` YAML no se pide ni se
/// guarda: alcanza con la letra plana y la sincronizada en formato LRC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LrclibLyrics {
    pub id: i64,
    pub plain_lyrics: Option<String>,
    pub synced_lyrics: Option<String>,
    pub instrumental: bool,
}

/// Forma del JSON de `GET /api/get` (solo los campos que usamos).
#[derive(Debug, serde::Deserialize)]
struct ApiRecord {
    id: i64,
    #[serde(default)]
    instrumental: bool,
    #[serde(rename = "plainLyrics", default)]
    plain_lyrics: Option<String>,
    #[serde(rename = "syncedLyrics", default)]
    synced_lyrics: Option<String>,
}

fn non_empty_text(text: Option<String>) -> Option<String> {
    text.filter(|t| !t.trim().is_empty())
}

/// Parsea el cuerpo de un 200 de `/api/get`.
fn parse_record(body: &str) -> Result<LrclibLyrics, LrclibError> {
    let record: ApiRecord =
        serde_json::from_str(body).map_err(|e| LrclibError::Malformed(e.to_string()))?;
    Ok(LrclibLyrics {
        id: record.id,
        plain_lyrics: non_empty_text(record.plain_lyrics),
        synced_lyrics: non_empty_text(record.synced_lyrics),
        instrumental: record.instrumental,
    })
}

/// Errores del cliente LRCLIB. Ninguno de estos se guarda en la caché:
/// solo un 200 se persiste como encontrado y un 404 como negativa.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LrclibError {
    /// El cliente está deshabilitado por configuración (`RUSONIC_LRCLIB_ENABLED`).
    #[error("cliente LRCLIB deshabilitado")]
    Disabled,
    /// 401: la doc lo usa para credenciales inválidas; nosotros no
    /// mandamos ninguna, así que es un rechazo del servicio.
    #[error("LRCLIB rechazó el pedido (401)")]
    Unauthorized,
    /// 429 sostenido tras agotar los reintentos honrando Retry-After.
    #[error("LRCLIB: rate limit excedido")]
    RateLimited,
    /// 5xx sostenido tras agotar los reintentos.
    #[error("LRCLIB falló con estado {0}")]
    Server(u16),
    /// Otro 4xx (validación): no se reintenta.
    #[error("LRCLIB devolvió estado {0}")]
    Client(u16),
    /// Falla de red o timeout.
    #[error("error de transporte con LRCLIB: {0}")]
    Transport(String),
    /// El 200 no era el JSON esperado.
    #[error("respuesta de LRCLIB inválida: {0}")]
    Malformed(String),
}

/// Resultado de buscar la letra de una pista en LRCLIB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchOutcome {
    Found(LrclibLyrics),
    /// 404 `TrackNotFound`: puede aparecer en una consulta futura.
    NotFound,
}

/// Respuesta cruda del transporte HTTP (saturada a lo que el cliente usa).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportReply {
    pub status: u16,
    /// Header `Retry-After` en segundos, si vino.
    pub retry_after: Option<Duration>,
    pub body: String,
}

/// Futuro de un pedido del transporte.
pub type TransportFuture<'a> =
    Pin<Box<dyn Future<Output = Result<TransportReply, LrclibError>> + Send + 'a>>;

/// Transporte HTTP del cliente. El real usa reqwest; los tests inyectan
/// uno falso con respuestas guionadas.
pub trait LrcTransport: Send + Sync {
    fn get(&self, url: String) -> TransportFuture<'_>;
}

/// Transporte reqwest con nuestro `User-Agent` y timeouts cortos.
struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    fn new() -> Self {
        let client = reqwest::Client::builder()
            .user_agent(user_agent())
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { client }
    }
}

impl LrcTransport for ReqwestTransport {
    fn get(&self, url: String) -> TransportFuture<'_> {
        Box::pin(async move {
            let response = self
                .client
                .get(url)
                .send()
                .await
                .map_err(|e| LrclibError::Transport(e.to_string()))?;
            let status = response.status().as_u16();
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<u64>().ok())
                .map(Duration::from_secs);
            let body = response
                .text()
                .await
                .map_err(|e| LrclibError::Transport(e.to_string()))?;
            Ok(TransportReply {
                status,
                retry_after,
                body,
            })
        })
    }
}

/// Transporte de un cliente deshabilitado: nunca toca la red.
struct DisabledTransport;

impl LrcTransport for DisabledTransport {
    fn get(&self, _url: String) -> TransportFuture<'_> {
        Box::pin(async { Err(LrclibError::Disabled) })
    }
}

/// Estado del gate de pedidos: cuándo salió el último.
#[derive(Default)]
struct GateState {
    last_request_at: Option<tokio::time::Instant>,
}

/// Serializa los pedidos a LRCLIB y garantiza la demora mínima entre
/// ellos. El lock se sostiene durante todo el fetch (incluidos los
/// reintentos): la doc pide secuencialidad estricta.
struct RequestGate {
    state: Mutex<GateState>,
    min_interval: Duration,
}

impl RequestGate {
    fn new(min_interval: Duration) -> Self {
        Self {
            state: Mutex::new(GateState::default()),
            min_interval,
        }
    }

    /// Espera lo que falte para cumplir la demora mínima y marca la
    /// salida de este pedido.
    async fn wait_for_turn(&self, state: &mut GateState) {
        if let Some(last) = state.last_request_at {
            let earliest = last + self.min_interval;
            let now = tokio::time::Instant::now();
            if now < earliest {
                tokio::time::sleep(earliest - now).await;
            }
        }
        state.last_request_at = Some(tokio::time::Instant::now());
    }
}

/// Espera antes de reintentar: `Retry-After` (o el default de la doc)
/// más un jitter de hasta el 30 %, para no reintentar en oleada.
fn retry_delay(status: u16, retry_after: Option<Duration>) -> Duration {
    let base = retry_after.unwrap_or_else(|| match status {
        429 => Duration::from_secs(5),
        _ => Duration::from_secs(1),
    });
    base + jitter_for(base, rand::thread_rng().gen_range(0..=u64::MAX))
}

/// Jitter determinista para tests: `roll` recortado al 30 % de `base`.
fn jitter_for(base: Duration, roll: u64) -> Duration {
    let max_ms = base.as_millis() as u64 * 3 / 10;
    if max_ms == 0 {
        return Duration::ZERO;
    }
    Duration::from_millis(roll % (max_ms + 1))
}

/// Cliente LRCLIB: un único `GET /api/get` por búsqueda, con gate y
/// reintentos acotados. Barato de clonar vía `Arc` (lo guarda el estado).
pub struct LrclibClient {
    transport: Arc<dyn LrcTransport>,
    gate: Arc<RequestGate>,
    base_url: String,
    enabled: bool,
}

impl Default for LrclibClient {
    fn default() -> Self {
        Self::new()
    }
}

impl LrclibClient {
    /// Cliente real contra `https://lrclib.net`, habilitado (el default).
    pub fn new() -> Self {
        Self::with_transport(
            Arc::new(ReqwestTransport::new()),
            DEFAULT_BASE_URL,
            DEFAULT_MIN_INTERVAL,
        )
    }

    /// Cliente deshabilitado: `fetch` no toca la red (ver
    /// `is_enabled`, que la capa de uso consulta antes).
    pub fn disabled() -> Self {
        Self {
            transport: Arc::new(DisabledTransport),
            gate: Arc::new(RequestGate::new(DEFAULT_MIN_INTERVAL)),
            base_url: DEFAULT_BASE_URL.to_string(),
            enabled: false,
        }
    }

    /// Cliente con transporte inyectado (tests y mirrors locales).
    pub fn with_transport(
        transport: Arc<dyn LrcTransport>,
        base_url: &str,
        min_interval: Duration,
    ) -> Self {
        Self {
            transport,
            gate: Arc::new(RequestGate::new(min_interval)),
            base_url: base_url.trim_end_matches('/').to_string(),
            enabled: true,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Busca la mejor letra para la pista en LRCLIB. Nunca corre en
    /// paralelo con otro fetch de este cliente (gate global).
    pub async fn fetch(&self, query: &LyricsQuery) -> Result<FetchOutcome, LrclibError> {
        if !self.enabled {
            return Err(LrclibError::Disabled);
        }
        let url = build_get_url(&self.base_url, query);
        // El lock del gate se sostiene hasta el outcome final: ningún
        // otro fetch arranca mientras este reintenta.
        let mut gate_state = self.gate.state.lock().await;
        for attempt in 0..MAX_ATTEMPTS {
            self.gate.wait_for_turn(&mut gate_state).await;
            let reply = self.transport.get(url.clone()).await?;
            match reply.status {
                200 => return Ok(FetchOutcome::Found(parse_record(&reply.body)?)),
                404 => return Ok(FetchOutcome::NotFound),
                401 => return Err(LrclibError::Unauthorized),
                status if is_retryable(status) => {
                    if attempt + 1 == MAX_ATTEMPTS {
                        return Err(if status == 429 {
                            LrclibError::RateLimited
                        } else {
                            LrclibError::Server(status)
                        });
                    }
                    tokio::time::sleep(retry_delay(status, reply.retry_after)).await;
                }
                status => return Err(LrclibError::Client(status)),
            }
        }
        // Inalcanzable: la última vuelta siempre retorna.
        Err(LrclibError::Transport("sin intentos".into()))
    }
}

fn is_retryable(status: u16) -> bool {
    status == 429 || status == 503 || (500..600).contains(&status)
}

/// Percent-encode de un valor de query (deja pasar los no reservados).
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// URL de `GET /api/get` con los parámetros en orden fijo.
fn build_get_url(base_url: &str, query: &LyricsQuery) -> String {
    let mut url = format!(
        "{base_url}/api/get?track_name={}&artist_name={}",
        percent_encode(&query.track_name),
        percent_encode(&query.artist_name)
    );
    if let Some(album_name) = &query.album_name {
        url.push_str(&format!("&album_name={}", percent_encode(album_name)));
    }
    if let Some(duration_secs) = query.duration_secs {
        url.push_str(&format!("&duration={duration_secs}"));
    }
    url
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    fn reply(status: u16, retry_after_secs: Option<u64>, body: &str) -> TransportReply {
        TransportReply {
            status,
            retry_after: retry_after_secs.map(Duration::from_secs),
            body: body.to_string(),
        }
    }

    fn found_body() -> &'static str {
        r#"{"id":7,"trackName":"Tema","artistName":"Artista","albumName":"Álbum",
            "duration":180,"instrumental":false,"hasWordSync":false,
            "plainLyrics":"hola\nmundo","syncedLyrics":"[00:01.00] hola\n[00:02.00] mundo",
            "lyricsfile":"version: '1.0'"}"#
    }

    /// Transporte falso: respuestas guionadas en orden, URLs y tiempos
    /// de cada llamada registrados.
    struct FakeTransport {
        replies: Mutex<VecDeque<TransportReply>>,
        calls: Mutex<Vec<(String, tokio::time::Instant)>>,
        failure: Option<String>,
    }

    impl FakeTransport {
        fn new(replies: Vec<TransportReply>) -> Self {
            Self {
                replies: Mutex::new(replies.into()),
                calls: Mutex::new(Vec::new()),
                failure: None,
            }
        }

        fn failing(message: &str) -> Self {
            Self {
                failure: Some(message.to_string()),
                ..Self::new(Vec::new())
            }
        }

        async fn urls(&self) -> Vec<String> {
            self.calls
                .lock()
                .await
                .iter()
                .map(|(url, _)| url.clone())
                .collect()
        }

        async fn call_times(&self) -> Vec<tokio::time::Instant> {
            self.calls.lock().await.iter().map(|(_, at)| *at).collect()
        }
    }

    impl LrcTransport for FakeTransport {
        fn get(&self, url: String) -> TransportFuture<'_> {
            Box::pin(async move {
                self.calls
                    .lock()
                    .await
                    .push((url.to_string(), tokio::time::Instant::now()));
                if let Some(message) = &self.failure {
                    return Err(LrclibError::Transport(message.clone()));
                }
                self.replies
                    .lock()
                    .await
                    .pop_front()
                    .ok_or_else(|| LrclibError::Transport("sin respuestas guionadas".into()))
            })
        }
    }

    fn client_with(transport: Arc<FakeTransport>, min_interval: Duration) -> LrclibClient {
        LrclibClient::with_transport(transport, DEFAULT_BASE_URL, min_interval)
    }

    fn media(title: &str, artist: Option<&str>, album_artist: Option<&str>) -> MediaFile {
        MediaFile {
            path: "/m/a.mp3".into(),
            title: title.into(),
            artist: artist.map(str::to_string),
            album: Some("Disco".into()),
            album_artist: album_artist.map(str::to_string),
            track: None,
            disc: None,
            year: None,
            genre: None,
            duration_ms: Some(180_400),
            size: 1,
            mtime: 0,
            format: "mp3".into(),
            root: String::new(),
            physical_path: None,
            start_ms: None,
        }
    }

    fn query() -> LyricsQuery {
        LyricsQuery {
            track_name: "Tema".into(),
            artist_name: "Artista".into(),
            album_name: Some("Disco".into()),
            duration_secs: Some(180),
        }
    }

    #[test]
    fn default_client_is_the_enabled_real_one() {
        // `new()`/`default()` solo construyen el cliente: no hay red acá.
        assert!(LrclibClient::default().is_enabled());
        assert!(LrclibClient::new().is_enabled());
    }

    #[test]
    fn user_agent_names_app_version_and_homepage() {
        assert_eq!(
            user_agent(),
            format!(
                "rusonic/{} (https://github.com/NoItemName/rusonic)",
                env!("CARGO_PKG_VERSION")
            )
        );
    }

    #[test]
    fn build_get_url_encodes_all_params_in_fixed_order() {
        let query = LyricsQuery {
            track_name: "Canción & más".into(),
            artist_name: "Artista Ñ".into(),
            album_name: Some("Disco/One=1".into()),
            duration_secs: Some(233),
        };
        assert_eq!(
            build_get_url(DEFAULT_BASE_URL, &query),
            "https://lrclib.net/api/get?track_name=Canci%C3%B3n%20%26%20m%C3%A1s\
             &artist_name=Artista%20%C3%91&album_name=Disco%2FOne%3D1&duration=233"
        );
    }

    #[test]
    fn build_get_url_omits_missing_optional_params() {
        let query = LyricsQuery {
            album_name: None,
            duration_secs: None,
            ..query()
        };
        assert_eq!(
            build_get_url(DEFAULT_BASE_URL, &query),
            "https://lrclib.net/api/get?track_name=Tema&artist_name=Artista"
        );
    }

    #[test]
    fn from_media_builds_query_with_rounded_duration() {
        let got = LyricsQuery::from_media(&media(" Tema ", Some("Artista"), None)).unwrap();
        assert_eq!(got.track_name, "Tema");
        assert_eq!(got.duration_secs, Some(180));
    }

    #[test]
    fn from_media_falls_back_to_album_artist() {
        let file = media("Tema", None, Some("Varios"));
        assert_eq!(
            LyricsQuery::from_media(&file).unwrap().artist_name,
            "Varios"
        );
    }

    #[test]
    fn from_media_requires_title_and_artist() {
        assert!(LyricsQuery::from_media(&media("  ", Some("A"), None)).is_none());
        assert!(LyricsQuery::from_media(&media("T", None, None)).is_none());
        assert!(LyricsQuery::from_media(&media("T", Some(" "), Some(""))).is_none());
    }

    #[test]
    fn from_media_drops_duration_outside_api_range() {
        for (duration_ms, expected) in [
            (Some(0), None),
            (Some(499), None),
            (Some(500), Some(1)),
            (Some(3_600_499), Some(3600)),
            (Some(3_600_500), None),
            (None, None),
        ] {
            let mut file = media("T", Some("A"), None);
            file.duration_ms = duration_ms;
            assert_eq!(
                LyricsQuery::from_media(&file).unwrap().duration_secs,
                expected,
                "duration_ms={duration_ms:?}"
            );
        }
    }

    #[test]
    fn from_media_drops_empty_album() {
        let mut file = media("T", Some("A"), None);
        file.album = Some("  ".into());
        assert_eq!(LyricsQuery::from_media(&file).unwrap().album_name, None);
    }

    #[test]
    fn parse_record_reads_plain_synced_and_id() {
        let got = parse_record(found_body()).unwrap();
        assert_eq!(
            got,
            LrclibLyrics {
                id: 7,
                plain_lyrics: Some("hola\nmundo".into()),
                synced_lyrics: Some("[00:01.00] hola\n[00:02.00] mundo".into()),
                instrumental: false,
            }
        );
    }

    #[test]
    fn parse_record_normalizes_empty_texts_to_none() {
        let body = r#"{"id":9,"instrumental":true,"plainLyrics":"  ","syncedLyrics":null}"#;
        let got = parse_record(body).unwrap();
        assert_eq!(got.plain_lyrics, None);
        assert_eq!(got.synced_lyrics, None);
        assert!(got.instrumental);
    }

    #[test]
    fn parse_record_rejects_malformed_bodies() {
        assert!(matches!(
            parse_record("no json"),
            Err(LrclibError::Malformed(_))
        ));
        assert!(matches!(
            parse_record(r#"{"instrumental":false}"#),
            Err(LrclibError::Malformed(_))
        ));
    }

    #[tokio::test]
    async fn fetch_found_makes_one_request_to_the_get_url() {
        let transport = Arc::new(FakeTransport::new(vec![reply(200, None, found_body())]));
        let client = client_with(transport.clone(), Duration::ZERO);
        let outcome = client.fetch(&query()).await.unwrap();
        assert!(matches!(outcome, FetchOutcome::Found(ref l) if l.id == 7));
        assert_eq!(
            transport.urls().await,
            [build_get_url(DEFAULT_BASE_URL, &query())]
        );
    }

    #[tokio::test]
    async fn fetch_404_is_not_found_without_retry() {
        let transport = Arc::new(FakeTransport::new(vec![reply(
            404,
            None,
            r#"{"message":"Failed to find specified track","name":"TrackNotFound","statusCode":404}"#,
        )]));
        let client = client_with(transport.clone(), Duration::ZERO);
        assert_eq!(
            client.fetch(&query()).await.unwrap(),
            FetchOutcome::NotFound
        );
        assert_eq!(transport.urls().await.len(), 1);
    }

    #[tokio::test]
    async fn fetch_429_waits_retry_after_then_succeeds() {
        let transport = Arc::new(FakeTransport::new(vec![
            reply(429, Some(0), "{}"),
            reply(200, None, found_body()),
        ]));
        let client = client_with(transport.clone(), Duration::ZERO);
        assert!(matches!(
            client.fetch(&query()).await.unwrap(),
            FetchOutcome::Found(_)
        ));
        assert_eq!(transport.urls().await.len(), 2);
    }

    #[tokio::test]
    async fn fetch_429_exhausts_attempts_as_rate_limited() {
        let transport = Arc::new(FakeTransport::new(vec![
            reply(429, Some(0), "{}"),
            reply(429, Some(0), "{}"),
            reply(429, Some(0), "{}"),
            reply(200, None, found_body()),
        ]));
        let client = client_with(transport.clone(), Duration::ZERO);
        assert_eq!(client.fetch(&query()).await, Err(LrclibError::RateLimited));
        assert_eq!(transport.urls().await.len(), MAX_ATTEMPTS);
    }

    #[tokio::test]
    async fn fetch_503_then_404_is_not_found() {
        let transport = Arc::new(FakeTransport::new(vec![
            reply(503, Some(0), "{}"),
            reply(404, None, "{}"),
        ]));
        let client = client_with(transport.clone(), Duration::ZERO);
        assert_eq!(
            client.fetch(&query()).await.unwrap(),
            FetchOutcome::NotFound
        );
        assert_eq!(transport.urls().await.len(), 2);
    }

    #[tokio::test]
    async fn fetch_500_exhausts_attempts_as_server_error() {
        let transport = Arc::new(FakeTransport::new(vec![
            reply(500, Some(0), "{}"),
            reply(500, Some(0), "{}"),
            reply(500, Some(0), "{}"),
        ]));
        let client = client_with(transport.clone(), Duration::ZERO);
        assert_eq!(client.fetch(&query()).await, Err(LrclibError::Server(500)));
        assert_eq!(transport.urls().await.len(), MAX_ATTEMPTS);
    }

    #[tokio::test]
    async fn fetch_400_and_401_do_not_retry() {
        for (status, expected) in [
            (400, LrclibError::Client(400)),
            (401, LrclibError::Unauthorized),
        ] {
            let transport = Arc::new(FakeTransport::new(vec![reply(status, None, "{}")]));
            let client = client_with(transport.clone(), Duration::ZERO);
            assert_eq!(client.fetch(&query()).await, Err(expected));
            assert_eq!(transport.urls().await.len(), 1, "status {status}");
        }
    }

    #[tokio::test]
    async fn fetch_transport_error_does_not_retry() {
        let transport = Arc::new(FakeTransport::failing("timeout"));
        let client = client_with(transport.clone(), Duration::ZERO);
        assert_eq!(
            client.fetch(&query()).await,
            Err(LrclibError::Transport("timeout".into()))
        );
        assert_eq!(transport.urls().await.len(), 1);
    }

    #[tokio::test]
    async fn fetch_on_disabled_client_errors_without_transport() {
        let client = LrclibClient::disabled();
        assert!(!client.is_enabled());
        assert_eq!(client.fetch(&query()).await, Err(LrclibError::Disabled));
        // El transporte deshabilitado también se niega por las dudas.
        assert_eq!(
            DisabledTransport
                .get("https://lrclib.net/api/get".to_string())
                .await,
            Err(LrclibError::Disabled)
        );
    }

    #[tokio::test]
    async fn fetches_are_spaced_by_the_min_interval() {
        let transport = Arc::new(FakeTransport::new(vec![
            reply(404, None, "{}"),
            reply(404, None, "{}"),
        ]));
        let client = client_with(transport.clone(), Duration::from_millis(80));
        client.fetch(&query()).await.unwrap();
        client.fetch(&query()).await.unwrap();
        let times = transport.call_times().await;
        assert_eq!(times.len(), 2);
        assert!(
            times[1] >= times[0] + Duration::from_millis(70),
            "second fetch started too early: {:?}",
            times[1] - times[0]
        );
    }

    #[test]
    fn jitter_stays_within_thirty_percent_of_the_base_delay() {
        let base = Duration::from_secs(10);
        for roll in [0, 1, 999, u64::MAX, 1500] {
            assert!(
                jitter_for(base, roll) <= Duration::from_secs(3),
                "roll={roll}"
            );
        }
        assert_eq!(jitter_for(Duration::ZERO, 123), Duration::ZERO);
        assert_eq!(jitter_for(base, 0), Duration::ZERO);
        assert_eq!(jitter_for(base, 1501), Duration::from_millis(1501));
    }

    #[test]
    fn retry_delay_defaults_follow_the_docs() {
        // 503 sin header: base de 1 s; 429 sin header: base de 5 s. La
        // tolerancia es el jitter máximo del 30 %.
        let overloaded = retry_delay(503, None);
        assert!((Duration::from_secs(1)..=Duration::from_millis(1300)).contains(&overloaded));
        let limited = retry_delay(429, None);
        assert!((Duration::from_secs(5)..=Duration::from_millis(6500)).contains(&limited));
        // Con Retry-After explícito manda ese valor (+ jitter).
        let explicit = retry_delay(429, Some(Duration::from_secs(2)));
        assert!((Duration::from_secs(2)..=Duration::from_millis(2600)).contains(&explicit));
    }

    #[test]
    fn retryable_statuses_match_the_docs() {
        for status in [429, 500, 502, 503] {
            assert!(is_retryable(status), "{status}");
        }
        for status in [200, 400, 401, 404] {
            assert!(!is_retryable(status), "{status}");
        }
    }
}
