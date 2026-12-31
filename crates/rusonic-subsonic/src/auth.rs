//! Autenticación Subsonic REST, con `v` (versión) y `c` (cliente)
//! obligatorios y una de estas credenciales:
//!
//! - `u` + `p`: la contraseña o la clave para apps, plana o como
//!   `enc:<hex UTF-8>`. El prefijo se interpreta siempre: una contraseña que
//!   de verdad empieza con "enc:" solo se puede mandar en hex.
//! - `u` + `t` + `s`: `t = md5(clave + salt)`. Solo con la clave para apps,
//!   porque de la contraseña no se guarda más que un hash bcrypt.
//! - `apiKey` (OpenSubsonic): la clave para apps sola, sin `u`.
//!
//! Códigos de error (los del reference y los de la extensión
//! `apiKeyAuthentication`): 0 genérico, 10 parámetro faltante, 20 cliente muy
//! viejo, 30 servidor muy viejo, 40 usuario/contraseña incorrectos, 41 token
//! no disponible, 43 credenciales en conflicto, 44 clave incorrecta.

use std::sync::Arc;

use axum::extract::RawQuery;
use axum::response::Response;
use axum::{extract::State, middleware::Next};
use md5::{Digest, Md5};
use rusonic_core::User;
use rusonic_db::Db;

use crate::document::Format;
use crate::password::{same_bytes, Passwords};

/// Versión del protocolo REST que anunciamos (la misma que el XSD de referencia).
pub(crate) const API_VERSION: &str = "1.16.1";

/// Lo que se responde cuando no se puede autenticar: código y mensaje.
type Rejection = (u32, &'static str);

const GENERIC: Rejection = (0, "A generic error.");
const MISSING: Rejection = (10, "Required parameter is missing.");
const WRONG_PASSWORD: Rejection = (40, "Wrong username or password.");
/// El mismo para cualquier token que no valida: no dice si el usuario existe
/// ni si tiene clave. Con el 41 los clientes pasan a mandar la contraseña.
const TOKEN_UNAVAILABLE: Rejection = (
    41,
    "Token authentication failed. Use your password, or an app key created in the web settings.",
);
const CONFLICT: Rejection = (
    43,
    "Multiple conflicting authentication mechanisms provided.",
);
const WRONG_KEY: Rejection = (44, "Invalid API key.");

/// Estado de la autenticación, compartido por todos los pedidos.
#[derive(Clone)]
pub(crate) struct Auth {
    db: Db,
    passwords: Arc<Passwords>,
}

impl Auth {
    pub(crate) fn new(db: Db) -> Self {
        Self {
            db,
            passwords: Arc::new(Passwords::new()),
        }
    }
}

/// Parámetros de autenticación ya extraídos del query string.
#[derive(Debug, Default, PartialEq, Eq)]
struct AuthParams {
    u: Option<String>,
    p: Option<String>,
    s: Option<String>,
    t: Option<String>,
    v: Option<String>,
    c: Option<String>,
    f: Option<String>,
    api_key: Option<String>,
}

/// Middleware: valida credenciales en `/rest/*` y corta con el error
/// Subsonic correspondiente (HTTP 200 + `status="failed"`, como el reference).
pub(crate) async fn require_auth(
    State(auth): State<Auth>,
    RawQuery(query): RawQuery,
    mut request: axum::extract::Request,
    next: Next,
) -> Response {
    let params = parse_params(query.as_deref());
    match authenticate(&auth, &params).await {
        Ok(user) => {
            request.extensions_mut().insert(user);
            next.run(request).await
        }
        Err((code, message)) => api_error(code, message, params.f.as_deref()),
    }
}

/// Parsea el query string en los parámetros que nos importan.
fn parse_params(query: Option<&str>) -> AuthParams {
    let mut out = AuthParams::default();
    let Some(query) = query else {
        return out;
    };
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        let v = v.into_owned();
        match &*k {
            "u" => out.u = Some(v),
            "p" => out.p = Some(v),
            "s" => out.s = Some(v),
            "t" => out.t = Some(v),
            "v" => out.v = Some(v),
            "c" => out.c = Some(v),
            "f" => out.f = Some(v),
            "apiKey" => out.api_key = Some(v),
            _ => {}
        }
    }
    out
}

/// Rechaza las versiones de cliente incompatibles.
/// Reglas EXACTAS del reference (`checkAPIVersion`):
/// server.major > client.major -> 20 (cliente debe actualizar);
/// server.major < client.major o server.minor < client.minor -> 30
/// (servidor debe actualizar).
fn check_version(client_v: &str) -> Result<(), Rejection> {
    let server = parse_version(API_VERSION);
    let client = parse_version(client_v);
    if server.0 > client.0 {
        Err((
            20,
            "Incompatible Rusonic REST protocol version. Client must upgrade.",
        ))
    } else if server.0 < client.0 || server.1 < client.1 {
        Err((
            30,
            "Incompatible Rusonic REST protocol version. Server must upgrade.",
        ))
    } else {
        Ok(())
    }
}

/// "1.16.1" -> (1, 16). Componentes no numéricos cuentan como 0.
fn parse_version(v: &str) -> (u32, u32) {
    let mut parts = v.split('.');
    let major = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    (major, minor)
}

/// El usuario del pedido, o por qué se lo rechaza.
async fn authenticate(auth: &Auth, params: &AuthParams) -> Result<User, Rejection> {
    let (Some(version), Some(_)) = (&params.v, &params.c) else {
        return Err(MISSING);
    };
    check_version(version)?;

    if let Some(key) = &params.api_key {
        // La clave ya dice quién es: con otras credenciales sería ambiguo.
        if [&params.u, &params.p, &params.t, &params.s]
            .iter()
            .any(|other| other.is_some())
        {
            return Err(CONFLICT);
        }
        // Se compara con todas (son pocas) en vez de buscarla en la DB, que
        // tardaría distinto según cuánto se parezca a una real.
        let users = auth.db.all_users().await.map_err(|_| GENERIC)?;
        let owner = users.into_iter().find(|u| has_key(u, key));
        return owner.ok_or(WRONG_KEY);
    }

    let username = params.u.as_deref().map(str::trim).unwrap_or_default();
    if username.is_empty() {
        return Err(MISSING);
    }
    let user = auth.db.get_user(username).await.map_err(|_| GENERIC)?;

    if let Some(p) = &params.p {
        let password = decode_password(p).ok_or(WRONG_PASSWORD)?;
        let valid = user.as_ref().is_some_and(|u| has_key(u, &password))
            || auth.passwords.matches(&password, user.as_ref()).await;
        return user.filter(|_| valid).ok_or(WRONG_PASSWORD);
    }

    if let (Some(token), Some(salt)) = (&params.t, &params.s) {
        // Sin usuario o sin clave se calcula lo mismo, sobre una clave vacía.
        let key = user.as_ref().and_then(app_key);
        let expected = Md5::new()
            .chain_update(key.unwrap_or_default())
            .chain_update(salt)
            .finalize();
        let token = token.to_ascii_lowercase();
        let valid = same_bytes(hex::encode(expected).as_bytes(), token.as_bytes());
        let valid = valid && key.is_some();
        return user.filter(|_| valid).ok_or(TOKEN_UNAVAILABLE);
    }

    Err(MISSING)
}

/// El valor de `p`: `enc:<hex UTF-8>` se decodifica y lo demás va tal cual.
/// None si el hex no es válido.
fn decode_password(p: &str) -> Option<String> {
    match p.strip_prefix("enc:") {
        Some(encoded) => String::from_utf8(hex::decode(encoded).ok()?).ok(),
        None => Some(p.to_owned()),
    }
}

/// La clave para apps del usuario. Una vacía no cuenta como clave.
fn app_key(user: &User) -> Option<&str> {
    user.api_key.as_deref().filter(|key| !key.is_empty())
}

fn has_key(user: &User, candidate: &str) -> bool {
    app_key(user).is_some_and(|key| same_bytes(key.as_bytes(), candidate.as_bytes()))
}

/// Respuesta de error Subsonic (HTTP 200, `status="failed"`).
///
/// `format` puede ser None aunque el cliente haya pedido otro: el router
/// reescribe la respuesta según `f` (ver `gateway`).
pub(crate) fn api_error(code: u32, message: &str, format: Option<&str>) -> Response {
    // Sin el nombre de la función, JSONP queda como JSON hasta el router.
    let format = Format::new(format, None).unwrap_or(Format::Json);
    crate::document::failed(code, message, &format)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{header::CONTENT_TYPE, StatusCode};

    #[test]
    fn parse_params_extracts_known_keys_only() {
        let p = parse_params(Some("u=ana&p=secret&v=1.16.1&c=test&f=json&sk=otro"));
        assert_eq!(p.u.as_deref(), Some("ana"));
        assert_eq!(p.p.as_deref(), Some("secret"));
        assert_eq!(p.v.as_deref(), Some("1.16.1"));
        assert_eq!(p.c.as_deref(), Some("test"));
        assert_eq!(p.f.as_deref(), Some("json"));
        assert!(p.s.is_none() && p.t.is_none() && p.api_key.is_none());
        assert_eq!(parse_params(Some("apiKey=k")).api_key.as_deref(), Some("k"));
    }

    #[test]
    fn parse_params_handles_empty_and_none() {
        assert_eq!(parse_params(None), AuthParams::default());
        assert_eq!(parse_params(Some("")), AuthParams::default());
    }

    #[test]
    fn version_check_matches_reference_rules() {
        // Servidor 1.16.1
        for compatible in ["1.16.1", "1.16.0", "1.0.0"] {
            assert_eq!(check_version(compatible), Ok(()));
        }
        // "basura" parsea a (0,0).
        for (version, expected) in [("0.9.0", 20), ("basura", 20), ("2.0.0", 30), ("1.17.0", 30)] {
            let (code, _) = check_version(version).unwrap_err();
            assert_eq!(code, expected, "{version}");
        }
    }

    #[test]
    fn password_encoding() {
        let decoded = |p| decode_password(p);
        assert_eq!(decoded("secreto").as_deref(), Some("secreto"));
        assert_eq!(decoded("enc:c3b1").as_deref(), Some("ñ"));
        assert_eq!(decoded("enc:C3B1").as_deref(), Some("ñ"));
        assert_eq!(decoded("enc:").as_deref(), Some(""));
        // Una contraseña "enc:x" se manda como hex, y se decodifica una vez.
        assert_eq!(decoded("enc:656e633a78").as_deref(), Some("enc:x"));
        // Largo impar, fuera de hex, no ASCII y no UTF-8.
        for bad in ["enc:abc", "enc:zz", "enc:ñ", "enc:ff"] {
            assert_eq!(decoded(bad), None, "{bad}");
        }
    }

    #[test]
    fn api_error_xml_and_json_shapes() {
        let xml = api_error(40, "Wrong username or password.", None);
        assert_eq!(xml.status(), StatusCode::OK);
        assert_eq!(
            xml.headers()[CONTENT_TYPE].to_str().unwrap(),
            "application/xml"
        );

        let json = api_error(40, "Wrong username or password.", Some("json"));
        assert_eq!(json.status(), StatusCode::OK);
        assert_eq!(
            json.headers()[CONTENT_TYPE].to_str().unwrap(),
            "application/json"
        );
    }
}
