//! Account passwords: argon2id with a per-hash salt, plus verification of upstream's legacy
//! static-salt `+…` hashes so existing configs keep working.
//!
//! upstream stores `hash(global_salt, pw) → user` and looks a bare password up in that map, so
//! equal passwords hash equally and the in-memory cache holds plaintext. Here every account has
//! its own salted PHC hash; a bare password (upstream's password-only login) is checked against
//! each account, and the result is cached under an HMAC of the password with a per-process key,
//! so neither plaintext nor a reusable hash sits in memory.

use std::collections::HashMap;
use std::sync::{Condvar, LazyLock, Mutex, RwLock};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use fp_config::global::LegacyHashAlg;
use fp_config::{Account, Secret, UserName};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

/// Longer passwords are rejected before any hashing (argon2 cost is per byte too).
pub const MAX_PASSWORD_LEN: usize = 255;
/// Bound on the bare-password cache; cleared wholesale when full (cheap, and only costs rehashing).
const CACHE_MAX: usize = 4096;

/// How many argon2 computations may run at once, process-wide (audit F10). Each one allocates
/// its memory cost (19 MiB with the default parameters, more with a large legacy `ah-cost`), and
/// every wrong password costs one per account; unbounded, a burst of parallel wrong-password
/// requests ran up to the blocking pool's 512 threads at once — ~10 GB — before the ban counter
/// (which counts *after* verifying) could trip. Bounded, extra requests queue and memory stays at
/// `slots × cost`. One per CPU: more would not finish faster anyway.
static HASH_SLOTS: LazyLock<Slots> = LazyLock::new(|| Slots::new(hash_slots()));

/// How many argon2 runs may proceed at once: one per CPU, at most 16.
pub fn hash_slots() -> usize {
    std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .clamp(1, 16)
}

/// A counting semaphore for blocking code (std has none).
struct Slots {
    free: Mutex<usize>,
    cv: Condvar,
}

impl Slots {
    fn new(n: usize) -> Slots {
        Slots {
            free: Mutex::new(n),
            cv: Condvar::new(),
        }
    }

    /// Run `f` holding one slot; blocks while none is free.
    fn run<T>(&self, f: impl FnOnce() -> T) -> T {
        let mut free = self.free.lock().unwrap_or_else(|p| p.into_inner());
        while *free == 0 {
            free = self.cv.wait(free).unwrap_or_else(|p| p.into_inner());
        }
        *free -= 1;
        drop(free);
        // released by the guard even if `f` panics
        struct Release<'a>(&'a Slots);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                *self.0.free.lock().unwrap_or_else(|p| p.into_inner()) += 1;
                self.0.cv.notify_one();
            }
        }
        let _release = Release(self);
        f()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error(
        "account {0}: legacy `+` hash needs `ah-alg: argon2` and `ah-salt` (scrypt/sha2 hashes are not supported; use a plain or $argon2id$ password)"
    )]
    LegacyUnsupported(UserName),
    #[error("account {0}: invalid argon2 hash: {1}")]
    BadPhc(UserName, String),
    #[error("account {0}: {1}")]
    Hash(UserName, String),
    #[error("chpw needs a place for its password store: set `chpw-db` or `hist`")]
    ChpwNoStore,
    /// A `file:` password that was never read (`Config::resolve_secrets` not called).
    #[error("account {0}: its `file:` password was not read (a startup bug)")]
    UnreadFile(UserName),
}

enum Verifier {
    Phc(String),
    Legacy {
        hash: String,
        salt: String,
        params: Params,
        version: Version,
    },
}

impl Verifier {
    fn verify(&self, pw: &str) -> bool {
        HASH_SLOTS.run(|| self.verify_now(pw))
    }

    fn verify_now(&self, pw: &str) -> bool {
        match self {
            Verifier::Phc(phc) => PasswordHash::new(phc)
                .map(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
                .unwrap_or(false),
            Verifier::Legacy {
                hash,
                salt,
                params,
                version,
            } => {
                let mut out = [0u8; 24];
                let a = Argon2::new(Algorithm::Argon2id, *version, params.clone());
                if a.hash_password_into(pw.as_bytes(), salt.as_bytes(), &mut out)
                    .is_err()
                {
                    return false;
                }
                let ours = format!(
                    "+{}",
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(out)
                );
                ours.as_bytes().ct_eq(hash.as_bytes()).into()
            }
        }
    }
}

/// Upstream's static-salt argon2 (`+…`) verifier; `Ok(None)` when the config lacks the
/// `ah-alg: argon2` + `ah-salt` it needs.
fn legacy_verifier(
    hash: &str,
    legacy: LegacyHashAlg,
    salt: Option<&str>,
) -> Result<Option<Verifier>, String> {
    let (
        LegacyHashAlg::Argon2 {
            t,
            m_mib,
            p,
            version,
        },
        Some(salt),
    ) = (legacy, salt)
    else {
        return Ok(None);
    };
    Ok(Some(Verifier::Legacy {
        hash: hash.to_owned(),
        salt: salt.to_owned(),
        params: Params::new(m_mib * 1024, t, p, Some(24)).map_err(|e| e.to_string())?,
        version: Version::try_from(version).map_err(|e| e.to_string())?,
    }))
}

/// `pw` against a PHC string, within the process-wide argon2 limit (the one PHC check).
pub(crate) fn verify_phc(phc: &str, pw: &str) -> bool {
    Verifier::Phc(phc.to_owned()).verify(pw)
}

/// A slow, salted, deterministic fingerprint of a plain-text config password, for the session
/// stamps (`Authenticator::cred_stamp`). The stamps are stored with the sessions, and the key
/// that makes them unguessable lives in the same database: a fast hash of the password would
/// let whoever reads that file test guesses at SHA-256 speed. argon2 makes each guess as dear
/// as against the account's own hash. Deterministic (fixed `salt`), so a restart computes the
/// same stamp; the `salt` comes from the per-installation stamp key and the user name.
pub(crate) fn slow_fingerprint(pw: &str, salt: &[u8; 16]) -> [u8; 32] {
    let mut out = [0u8; 32];
    HASH_SLOTS.run(|| {
        // argon2 cannot fail for these sizes; an all-zero fingerprint would only mean the
        // account's sessions never validate (a sign-in again), never a wrong match
        let _ = Argon2::default().hash_password_into(pw.as_bytes(), salt, &mut out);
    });
    out
}

/// Hash a password for storage (also used by the future "change password" endpoint).
pub fn hash_password(pw: &str) -> Result<String, String> {
    let salt = SaltString::encode_b64(&rand::random::<[u8; 16]>()).map_err(|e| e.to_string())?;
    HASH_SLOTS.run(|| {
        Argon2::default()
            .hash_password(pw.as_bytes(), &salt)
            .map(|h| h.to_string())
            .map_err(|e| e.to_string())
    })
}

pub struct Accounts {
    list: Vec<(UserName, Verifier)>,
    /// Passwords the users changed themselves (`chpw`): replace the config's for that account.
    overrides: RwLock<HashMap<UserName, Verifier>>,
    cache_key: [u8; 32],
    /// HMAC(pw) → user, for bare-password logins only.
    cache: Mutex<HashMap<[u8; 32], UserName>>,
    /// For share passwords upstream stored as `+…` hashes.
    legacy: LegacyHashAlg,
    legacy_salt: Option<String>,
    /// HMAC(stored hash, pw) of share passwords that verified.
    share_ok: Mutex<std::collections::HashSet<[u8; 32]>>,
}

impl Accounts {
    pub fn new(
        accounts: &[Account],
        legacy: LegacyHashAlg,
        legacy_salt: Option<&str>,
    ) -> Result<Accounts, SetupError> {
        let mut list = Vec::with_capacity(accounts.len());
        for a in accounts {
            let v = match &a.secret {
                Secret::Plain(pw) => Verifier::Phc(
                    hash_password(pw).map_err(|e| SetupError::Hash(a.name.clone(), e))?,
                ),
                Secret::Phc(phc) => {
                    PasswordHash::new(phc)
                        .map_err(|e| SetupError::BadPhc(a.name.clone(), e.to_string()))?;
                    Verifier::Phc(phc.clone())
                }
                Secret::File(_) => return Err(SetupError::UnreadFile(a.name.clone())),
                Secret::Legacy(h) => match legacy_verifier(h, legacy, legacy_salt) {
                    Ok(Some(v)) => v,
                    Ok(None) => return Err(SetupError::LegacyUnsupported(a.name.clone())),
                    Err(e) => return Err(SetupError::Hash(a.name.clone(), e)),
                },
            };
            list.push((a.name.clone(), v));
        }
        Ok(Accounts {
            list,
            overrides: RwLock::default(),
            cache_key: rand::random(),
            cache: Mutex::new(HashMap::new()),
            legacy,
            legacy_salt: legacy_salt.map(str::to_owned),
            share_ok: Mutex::default(),
        })
    }

    pub fn exists(&self, user: &UserName) -> bool {
        self.list.iter().any(|(u, _)| u == user)
    }

    /// The PHC hash `user` set with `chpw`, if any (for session stamps).
    pub(crate) fn override_phc(&self, user: &UserName) -> Option<String> {
        let ov = self.overrides.read().unwrap_or_else(|p| p.into_inner());
        match ov.get(user)? {
            Verifier::Phc(phc) => Some(phc.clone()),
            Verifier::Legacy { .. } => None,
        }
    }

    /// Username + password. Blocking (argon2 on a cache miss): call from a blocking context.
    /// Successes are cached like bare passwords: WebDAV clients and scripts send Basic
    /// `user:pw` with every request, and an argon2 run per request made each one ~50 ms slower
    /// and queued them behind the process-wide hashing slots.
    pub fn verify(&self, user: &UserName, pw: &str) -> bool {
        if pw.len() > MAX_PASSWORD_LEN {
            return false;
        }
        let key = self.named_key(user, pw);
        if self
            .cache
            .lock()
            .is_ok_and(|c| c.get(&key).is_some_and(|u| u == user))
        {
            return true;
        }
        // held until the result is cached, as in `find_by_password`
        let ov = self.overrides.read().unwrap_or_else(|p| p.into_inner());
        let ok = match ov.get(user) {
            Some(v) => v.verify(pw),
            None => self.list.iter().any(|(u, v)| u == user && v.verify(pw)),
        };
        if ok {
            self.remember(key, user);
        }
        ok
    }

    fn remember(&self, key: [u8; 32], user: &UserName) {
        if let Ok(mut c) = self.cache.lock() {
            if c.len() >= CACHE_MAX {
                c.clear();
            }
            c.insert(key, user.clone());
        }
    }

    /// Replace `user`'s password with the PHC hash `phc` (a changed password), and forget every
    /// cached bare-password match, so the old password stops working at once.
    pub(crate) fn set_override(&self, user: &UserName, phc: &str) -> Result<(), String> {
        PasswordHash::new(phc).map_err(|e| e.to_string())?;
        let mut ov = self.overrides.write().unwrap_or_else(|p| p.into_inner());
        ov.insert(user.clone(), Verifier::Phc(phc.to_owned()));
        // cleared under the write lock (see `find_by_password`)
        if let Ok(mut c) = self.cache.lock() {
            c.clear();
        }
        Ok(())
    }

    /// Password only (upstream's login model: `?pw=`, `PW:`, the login form). Blocking.
    pub fn find_by_password(&self, pw: &str) -> Option<UserName> {
        if pw.is_empty() || pw.len() > MAX_PASSWORD_LEN {
            return None;
        }
        let key = self.cache_key(pw);
        if let Some(u) = self.cache.lock().ok()?.get(&key) {
            return Some(u.clone());
        }
        // held until the result is cached: a password change (write lock) cannot slip in
        // between the check and the insert and leave the old password cached
        let ov = self.overrides.read().unwrap_or_else(|p| p.into_inner());
        let user = self
            .list
            .iter()
            .find(|(u, v)| ov.get(u).unwrap_or(v).verify(pw))
            .map(|(u, _)| u.clone())?;
        self.remember(key, &user);
        Some(user)
    }

    /// A share password against its stored hash: our PHC (`$argon2id$…`), or upstream's `+…`
    /// (imported shares, verified with the config's `ah-salt`). Successes are cached (clients
    /// send the password with every request). Blocking (argon2) on a miss.
    pub fn verify_share(&self, stored: &str, pw: &str) -> bool {
        if pw.is_empty() || pw.len() > MAX_PASSWORD_LEN {
            return false;
        }
        let k = self.cache_key(&format!("{stored}\0{pw}"));
        if self.share_ok.lock().is_ok_and(|c| c.contains(&k)) {
            return true;
        }
        let ok = if stored.starts_with('+') {
            legacy_verifier(stored, self.legacy, self.legacy_salt.as_deref())
                .ok()
                .flatten()
                .is_some_and(|v| v.verify(pw))
        } else {
            Verifier::Phc(stored.to_owned()).verify(pw)
        };
        if ok && let Ok(mut c) = self.share_ok.lock() {
            if c.len() >= CACHE_MAX {
                c.clear();
            }
            c.insert(k);
        }
        ok
    }

    fn cache_key(&self, pw: &str) -> [u8; 32] {
        let mut m = <Hmac<Sha256> as Mac>::new_from_slice(&self.cache_key).expect("any key length");
        m.update(pw.as_bytes());
        m.finalize().into_bytes().into()
    }

    /// The cache key of a `user` + `pw` pair; domain-separated from [`Self::cache_key`] (a
    /// leading byte no bare-password key has, and the name length-prefixed), so no bare
    /// password can hit a named entry or the other way round.
    fn named_key(&self, user: &UserName, pw: &str) -> [u8; 32] {
        let mut m = <Hmac<Sha256> as Mac>::new_from_slice(&self.cache_key).expect("any key length");
        m.update(&[0xff]);
        m.update(&(user.as_str().len() as u64).to_le_bytes());
        m.update(user.as_str().as_bytes());
        m.update(pw.as_bytes());
        m.finalize().into_bytes().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_bound_concurrency() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let slots = std::sync::Arc::new(Slots::new(3));
        let (now, peak) = (
            std::sync::Arc::new(AtomicUsize::new(0)),
            std::sync::Arc::new(AtomicUsize::new(0)),
        );
        let threads: Vec<_> = (0..12)
            .map(|_| {
                let (s, now, peak) = (slots.clone(), now.clone(), peak.clone());
                std::thread::spawn(move || {
                    s.run(|| {
                        let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(n, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        now.fetch_sub(1, Ordering::SeqCst);
                    })
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(
            peak.load(Ordering::SeqCst),
            3,
            "never more than the slots, and all of them used"
        );
        // a panic inside releases its slot
        let s2 = slots.clone();
        let _ = std::thread::spawn(move || s2.run(|| panic!("boom"))).join();
        assert_eq!(*slots.free.lock().unwrap(), 3);
    }

    fn acct(name: &str, secret: Secret) -> Account {
        Account {
            name: UserName::new(name).unwrap(),
            secret,
        }
    }

    #[test]
    fn plain_passwords_are_hashed_with_unique_salts() {
        let a = Accounts::new(
            &[
                acct("a", Secret::Plain("same".into())),
                acct("b", Secret::Plain("other".into())),
            ],
            LegacyHashAlg::None,
            None,
        )
        .unwrap();
        let (Verifier::Phc(h1), Verifier::Phc(h2)) = (&a.list[0].1, &a.list[1].1) else {
            panic!()
        };
        assert!(h1.starts_with("$argon2id$") && h1 != h2);
        assert_eq!(a.find_by_password("other").unwrap().as_str(), "b");
        assert_eq!(
            a.find_by_password("other").unwrap().as_str(),
            "b",
            "cached path"
        );
        assert!(a.find_by_password("nope").is_none());
        assert!(a.find_by_password("").is_none());
        assert!(a.verify(&UserName::new("a").unwrap(), "same"));
        assert!(!a.verify(&UserName::new("a").unwrap(), "other"));
        assert!(
            a.find_by_password(&"x".repeat(MAX_PASSWORD_LEN + 1))
                .is_none()
        );
    }

    /// A vector made by upstream's scheme with python argon2-cffi (`hash_secret`, Type.ID,
    /// t=1, m=1 MiB, p=1, v=19, 24 bytes, urlsafe base64, `+` prefix) for `hunter2` and salt
    /// `fixturesalt` — test-friendly cost; upstream's default is t=3 m=256 p=4.
    #[test]
    fn legacy_upstream_hash_verifies() {
        let alg = LegacyHashAlg::Argon2 {
            t: 1,
            m_mib: 1,
            p: 1,
            version: 19,
        };
        let h = "+5_F28hxiOwUgKr-jzkauJlu363E1CQ6X".to_owned();
        let a = Accounts::new(&[acct("old", Secret::Legacy(h))], alg, Some("fixturesalt")).unwrap();
        assert_eq!(a.find_by_password("hunter2").unwrap().as_str(), "old");
        assert!(a.find_by_password("hunter3").is_none());
        assert!(
            Accounts::new(
                &[acct("x", Secret::Legacy("+".repeat(33)))],
                LegacyHashAlg::None,
                None
            )
            .is_err()
        );
    }
}
