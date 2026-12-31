//! Lo que es igual para todos los endpoints, antes de elegir uno.
//!
//! - `/rest/<x>.view` es `/rest/<x>`.
//! - Un POST con los parámetros en un formulario es un GET con esos parámetros
//!   en la query, que es donde los leen la autenticación y los handlers.
//! - La respuesta se escribe en el formato pedido con `f`, sin que la
//!   autenticación ni los handlers tengan que saberlo.

use axum::body::Body;
use axum::extract::Request;
use axum::http::header::CONTENT_TYPE;
use axum::http::uri::{PathAndQuery, Uri};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;

use crate::browse::{param, params};
use crate::document::{failed, finish, Format};

/// Tope del formulario. Una URI no puede medir más, y un GET ya lo tenía.
const MAX_FORM: usize = 64 * 1024;

pub(crate) async fn gateway(request: Request, next: Next) -> Response {
    let (request, complete) = read_form(request).await;
    let query = params(request.uri().query());
    let Some(format) = Format::new(param(&query, "f"), param(&query, "callback")) else {
        return failed(10, "Missing or invalid callback.", &Format::Json);
    };
    if !complete {
        return failed(0, "The form is too long or could not be read.", &format);
    }
    finish(next.run(strip_view(request)).await, &format)
}

/// Quita el sufijo `.view` de la ruta.
fn strip_view(mut request: Request) -> Request {
    let uri = request.uri();
    let stripped = uri
        .path()
        .strip_suffix(".view")
        .and_then(|path| with_path_and_query(uri, path, uri.query()));
    if let Some(uri) = stripped {
        *request.uri_mut() = uri;
    }
    request
}

/// Pasa un POST a GET, con los campos del formulario detrás de los de la
/// query. El segundo valor es false si faltan, porque el formulario no se pudo
/// leer o no entra en una URI.
async fn read_form(request: Request) -> (Request, bool) {
    if request.method() != Method::POST {
        return (request, true);
    }
    let (mut parts, body) = request.into_parts();
    parts.method = Method::GET;
    let is_form = parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| {
            v.trim()
                .eq_ignore_ascii_case("application/x-www-form-urlencoded")
        });
    if !is_form {
        return (Request::from_parts(parts, Body::empty()), true);
    }
    let uri = match axum::body::to_bytes(body, MAX_FORM).await {
        Ok(form) => {
            // Se vuelve a codificar: el cuerpo puede traer bytes que una URI no.
            let query = form_urlencoded::Serializer::new(String::new())
                .extend_pairs(params(parts.uri.query()))
                .extend_pairs(form_urlencoded::parse(&form))
                .finish();
            with_path_and_query(&parts.uri, parts.uri.path(), Some(&query))
        }
        Err(_) => None,
    };
    let complete = uri.is_some();
    if let Some(uri) = uri {
        parts.uri = uri;
    }
    (Request::from_parts(parts, Body::empty()), complete)
}

fn with_path_and_query(uri: &Uri, path: &str, query: Option<&str>) -> Option<Uri> {
    let path_and_query = match query {
        Some(query) => PathAndQuery::try_from(format!("{path}?{query}")),
        None => PathAndQuery::try_from(path),
    };
    let mut parts = uri.clone().into_parts();
    parts.path_and_query = Some(path_and_query.ok()?);
    Uri::from_parts(parts).ok()
}
