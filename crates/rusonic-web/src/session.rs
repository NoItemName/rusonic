//! Sesiones web en memoria: token aleatorio -> a quién se autenticó.
//!
//! La UI no usa el auth Subsonic (query string); usa una cookie HttpOnly
//! con un token opaco. El store vive en memoria: al reiniciar el server
//! se pierden las sesiones (igual que el reference con `--default-import`
//! ausente, pero aceptable para un homelab).
//!
//! No guarda el usuario sino con qué hash de contraseña entró. Cada pedido lo
//! compara con el de la DB, así que cambiar la contraseña o borrar al usuario
//! cierra sus sesiones sin avisar a nadie, incluso las que se estaban abriendo
//! en ese momento. El rol se lee siempre de la DB.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rusonic_core::User;

/// Nombre de la cookie de sesión.
pub(crate) const COOKIE_NAME: &str = "rusonic_sess";

/// A quién y con qué contraseña se autenticó una sesión.
#[derive(Clone)]
pub(crate) struct Session {
    pub username: String,
    password_hash: String,
}

impl Session {
    /// Si `user` es el mismo que entró y no cambió su contraseña. El hash
    /// lleva una sal aleatoria: no se repite ni con la misma contraseña.
    pub(crate) fn is_of(&self, user: &User) -> bool {
        self.username == user.username && self.password_hash == user.password_hash
    }
}

/// Store de sesiones: token (hex) -> sesión. Clone barato (Arc).
#[derive(Clone, Default)]
pub(crate) struct Sessions {
    inner: Arc<Mutex<HashMap<String, Session>>>,
}

impl Sessions {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Crea una sesión para `user` y devuelve el token.
    pub(crate) fn login(&self, user: &User) -> String {
        let token = random_token();
        self.renew(&token, user);
        token
    }

    /// Deja la sesión abierta después de que `user` cambió su contraseña.
    pub(crate) fn renew(&self, token: &str, user: &User) {
        let session = Session {
            username: user.username.clone(),
            password_hash: user.password_hash.clone(),
        };
        self.lock().insert(token.to_owned(), session);
    }

    /// Sesión de un token, o None si no existe / fue cerrada. Puede estar
    /// vencida: ver [`Session::is_of`].
    pub(crate) fn get(&self, token: &str) -> Option<Session> {
        self.lock().get(token).cloned()
    }

    /// Cierra la sesión de un token (idempotente).
    pub(crate) fn logout(&self, token: &str) {
        self.lock().remove(token);
    }

    /// Cierra una sesión vencida, salvo que otro pedido la haya renovado
    /// después de leerla.
    pub(crate) fn expire(&self, token: &str, stale: &Session) {
        let mut sessions = self.lock();
        if sessions
            .get(token)
            .is_some_and(|s| s.password_hash == stale.password_hash)
        {
            sessions.remove(token);
        }
    }

    /// Cantidad de sesiones vivas (tests).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.lock().len()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Session>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Token aleatorio de 32 caracteres hex (128 bits).
pub(crate) fn random_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Extrae el valor de la cookie de sesión de un header Cookie.
/// Devuelve None si no está presente o el valor está vacío.
pub(crate) fn session_token_from_cookie(
    header: Option<&axum::http::HeaderValue>,
) -> Option<String> {
    let header = header?;
    let raw = header.to_str().ok()?;
    for pair in raw.split(';') {
        let pair = pair.trim();
        if let Some(value) = pair.strip_prefix(&format!("{COOKIE_NAME}=")) {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(name: &str) -> User {
        User {
            username: name.into(),
            password_hash: rusonic_core::hash_password("x").unwrap(),
            api_key: None,
            admin: false,
        }
    }

    #[test]
    fn login_get_logout_roundtrip() {
        let s = Sessions::new();
        let u = user("ana");
        let token = s.login(&u);
        assert_eq!(token.len(), 32);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(s.get(&token).unwrap().username, "ana");
        assert_eq!(s.len(), 1);
        s.logout(&token);
        assert!(s.get(&token).is_none());
        assert_eq!(s.len(), 0);
        // Logout de token inexistente: no paniquea.
        s.logout("nope");
    }

    #[test]
    fn session_belongs_to_one_password() {
        let s = Sessions::new();
        let before = user("ana");
        let token = s.login(&before);
        assert!(s.get(&token).unwrap().is_of(&before));
        // Otro hash: cambió la contraseña o es otro usuario con ese nombre.
        let after = user("ana");
        assert!(!s.get(&token).unwrap().is_of(&after));
        let stale = s.get(&token).unwrap();
        s.renew(&token, &after);
        // Un pedido que leyó la sesión antes de renovarla no la cierra.
        s.expire(&token, &stale);
        assert!(s.get(&token).unwrap().is_of(&after));
        s.expire(&token, &s.get(&token).unwrap());
        assert_eq!(s.len(), 0);
    }

    #[test]
    fn tokens_are_unique() {
        let s = Sessions::new();
        let a = s.login(&user("a"));
        let b = s.login(&user("b"));
        assert_ne!(a, b);
        assert_eq!(s.len(), 2);
    }

    #[test]
    fn clone_shares_store() {
        let s = Sessions::new();
        let token = s.login(&user("x"));
        let clone = s.clone();
        assert!(clone.get(&token).is_some());
    }

    #[test]
    fn cookie_extraction() {
        use axum::http::HeaderValue;
        let h = HeaderValue::from_static("other=1; rusonic_sess=abc123; x=2");
        assert_eq!(
            session_token_from_cookie(Some(&h)).as_deref(),
            Some("abc123")
        );
        // Sin cookie de sesión.
        let h = HeaderValue::from_static("other=1");
        assert_eq!(session_token_from_cookie(Some(&h)), None);
        // Cookie vacía.
        let h = HeaderValue::from_static("rusonic_sess=");
        assert_eq!(session_token_from_cookie(Some(&h)), None);
        // Sin header.
        assert_eq!(session_token_from_cookie(None), None);
        // Header no-UTF8.
        let h = HeaderValue::from_bytes(&[0xff, 0xfe]).unwrap();
        assert_eq!(session_token_from_cookie(Some(&h)), None);
    }
}
