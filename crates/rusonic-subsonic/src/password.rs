//! Verificación de contraseñas para pedidos en ráfaga.
//!
//! Los clientes mandan la contraseña en cada pedido y bcrypt tarda decenas de
//! milisegundos: una pantalla de portadas ocuparía todos los núcleos. Por eso
//! se recuerda un rato la última contraseña correcta de cada usuario.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use md5::{Digest, Md5};
use rand::RngCore;
use rusonic_core::User;
use tokio::sync::Semaphore;

/// Cuánto se recuerda una contraseña verificada.
const REMEMBER_FOR: Duration = Duration::from_secs(10 * 60);

/// Contraseñas verificadas hace poco. Guarda un digest con una clave aleatoria
/// del proceso, nunca la contraseña, y como mucho uno por usuario.
///
/// El digest cubre también el hash bcrypt del usuario, que cambia con cada
/// contraseña nueva: cambiarla, o borrar al usuario y crear otro con el mismo
/// nombre, invalida lo recordado sin tener que avisar.
pub(crate) struct Passwords {
    key: [u8; 64],
    remember_for: Duration,
    verified: Mutex<HashMap<String, Verified>>,
    /// Limita los bcrypt simultáneos a la mitad de los núcleos.
    slots: Arc<Semaphore>,
}

struct Verified {
    digest: [u8; 16],
    until: Instant,
}

impl Passwords {
    pub(crate) fn new() -> Self {
        let mut key = [0; 64];
        rand::thread_rng().fill_bytes(&mut key);
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        Self {
            key,
            remember_for: REMEMBER_FOR,
            verified: Mutex::default(),
            slots: Arc::new(Semaphore::new(cores.div_ceil(2))),
        }
    }

    /// Si `password` es la de `user`. Con None hace el trabajo igual y da
    /// false (ver [`rusonic_core::password_matches`]).
    pub(crate) async fn matches(&self, password: &str, user: Option<&User>) -> bool {
        if user.is_some_and(|u| self.remembers(password, u)) {
            return true;
        }
        let Ok(slot) = self.slots.clone().acquire_owned().await else {
            return false;
        };
        // Otro pedido de la misma ráfaga pudo verificarla durante la espera.
        if user.is_some_and(|u| self.remembers(password, u)) {
            return true;
        }
        let (candidate, account) = (password.to_owned(), user.cloned());
        let matches = tokio::task::spawn_blocking(move || {
            // Acá adentro: si el cliente se desconecta, bcrypt sigue igual.
            let _slot = slot;
            rusonic_core::password_matches(&candidate, account.as_ref())
        })
        .await
        .unwrap_or(false);
        if let (true, Some(user)) = (matches, user) {
            self.remember(password, user);
        }
        matches
    }

    fn remembers(&self, password: &str, user: &User) -> bool {
        let digest = self.digest(password, user);
        self.verified()
            .get(&user.username)
            .is_some_and(|v| v.until > Instant::now() && same_bytes(&v.digest, &digest))
    }

    fn remember(&self, password: &str, user: &User) {
        let now = Instant::now();
        let entry = Verified {
            digest: self.digest(password, user),
            until: now + self.remember_for,
        };
        let mut verified = self.verified();
        // De paso se van los usuarios borrados.
        verified.retain(|_, v| v.until > now);
        verified.insert(user.username.clone(), entry);
    }

    /// HMAC-MD5 del hash del usuario y la contraseña.
    fn digest(&self, password: &str, user: &User) -> [u8; 16] {
        let keyed = |pad: u8| Md5::new().chain_update(self.key.map(|b| b ^ pad));
        let inner = keyed(0x36)
            .chain_update(&user.password_hash)
            .chain_update([0])
            .chain_update(password)
            .finalize();
        keyed(0x5c).chain_update(inner).finalize().into()
    }

    fn verified(&self) -> MutexGuard<'_, HashMap<String, Verified>> {
        self.verified.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Compara sin cortar en la primera diferencia: la demora no revela cuánto
/// se acertó de un secreto. El largo no se oculta.
pub(crate) fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    let differences = a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y));
    a.len() == b.len() && std::hint::black_box(differences) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(name: &str, password: &str) -> User {
        User {
            username: name.into(),
            password_hash: rusonic_core::hash_password(password).unwrap(),
            api_key: None,
            admin: false,
        }
    }

    #[tokio::test]
    async fn remembers_only_the_right_password() {
        let passwords = Passwords::new();
        let ana = user("ana", "secreto");
        assert!(!passwords.matches("mala", Some(&ana)).await);
        assert!(!passwords.remembers("mala", &ana));
        assert!(!passwords.matches("secreto", None).await);

        assert!(!passwords.remembers("secreto", &ana));
        assert!(passwords.matches("secreto", Some(&ana)).await);
        assert!(passwords.remembers("secreto", &ana));
        assert!(passwords.matches("secreto", Some(&ana)).await);
        assert!(!passwords.matches("mala", Some(&ana)).await);
        // Una mala no hace olvidar la buena.
        assert!(passwords.remembers("secreto", &ana));
    }

    #[tokio::test]
    async fn a_new_hash_invalidates_what_was_remembered() {
        let passwords = Passwords::new();
        let before = user("ana", "secreto");
        assert!(passwords.matches("secreto", Some(&before)).await);
        // Mismo nombre y hasta la misma contraseña, pero otro hash.
        let after = user("ana", "secreto");
        assert!(!passwords.remembers("secreto", &after));
        let changed = user("ana", "otra");
        assert!(!passwords.matches("secreto", Some(&changed)).await);
    }

    #[tokio::test]
    async fn expires_and_keeps_one_entry_per_user() {
        let mut passwords = Passwords::new();
        let (ana, bob) = (user("ana", "a"), user("bob", "b"));
        for _ in 0..2 {
            assert!(passwords.matches("a", Some(&user("ana", "a"))).await);
        }
        assert_eq!(passwords.verified().len(), 1);

        passwords.remember_for = Duration::ZERO;
        assert!(passwords.matches("a", Some(&ana)).await);
        assert!(!passwords.remembers("a", &ana));
        // La vencida se va al entrar otra.
        assert!(passwords.matches("b", Some(&bob)).await);
        let left: Vec<_> = passwords.verified().keys().cloned().collect();
        assert_eq!(left, ["bob"]);
    }

    #[tokio::test]
    async fn nothing_kept_reveals_the_password() {
        let (one, other) = (Passwords::new(), Passwords::new());
        let ana = user("ana", "secreto");
        // La clave es de cada proceso: el digest no sirve fuera de él.
        assert_ne!(one.digest("secreto", &ana), other.digest("secreto", &ana));
    }

    #[test]
    fn same_bytes_compares_all_of_it() {
        assert!(same_bytes(b"", b""));
        assert!(same_bytes(b"abc", b"abc"));
        for other in [&b"abd"[..], b"xbc", b"ab", b"abcd", b""] {
            assert!(!same_bytes(b"abc", other));
        }
    }
}
