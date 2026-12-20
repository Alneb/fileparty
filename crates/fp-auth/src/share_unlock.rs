//! The share unlock cookie: a visitor gives a share's password once, and the browser then
//! proves it on every request under that share, including the ones that cannot carry a header
//! (`<img>`, `<video>` with Range, `<a download>`, a new tab, F5). docs/SECURITY.md §55.
//!
//! - **One cookie per share**, named `fp_s_<key>` with `Path=/<shr>/<key>/`: sent only to
//!   that share, so it cannot leak to another one, and two unlocked shares stay unlocked side
//!   by side.
//! - **Stateless** value: `v1.<issued, unix seconds>.<hex HMAC-SHA256>` over the key, the
//!   share's *stored password hash* and the issue time. Nothing to store or prune; a changed
//!   password (new salt, new hash) or a re-created share with the same key invalidates every
//!   cookie at once, and a deleted or expired share is a 404 before the cookie matters.
//! - The HMAC key is kept in `<hist>/fileparty-share-unlock.key` (0600, inside the server-state
//!   folder that is never served), so unlocks survive a restart. Without a global `hist` it is
//!   random per process: visitors then re-enter the password after a restart.
//! - Valid for `shr-unlock` (default 7 days) after it was issued (the cookie's `Max-Age` says the same, capped at the
//!   share's own expiry by the HTTP layer).

use std::path::Path;
use std::time::Duration;

use hmac::{Hmac, Mac};
use sha2::Sha256;

use fp_vfs::ShareKey;

/// The key file, in the global `hist`.
pub const KEY_FILE: &str = "fileparty-share-unlock.key";

/// The cookie of the share `key`: `fp_s_<key>` (keys are `[0-9A-Za-z_-]`, valid in a name).
pub fn cookie_name(key: &ShareKey) -> String {
    format!("fp_s_{}", key.as_str())
}

/// The HMAC key for unlock cookies.
pub struct UnlockKey([u8; 32]);

impl UnlockKey {
    /// From `<hist>/fileparty-share-unlock.key`, made on first use; random (and said so) without a
    /// `hist` or when the file cannot be read or written.
    pub fn load(hist: Option<&Path>) -> UnlockKey {
        let Some(dir) = hist else {
            tracing::info!(
                "share unlock cookies: no global hist, so they last until the next restart"
            );
            return UnlockKey(rand::random());
        };
        let path = dir.join(KEY_FILE);
        match read_or_create(&path) {
            Ok(k) => UnlockKey(k),
            Err(e) => {
                tracing::error!(
                    "share unlock cookies: cannot use {}: {e}; they last until the next restart",
                    path.display()
                );
                UnlockKey(rand::random())
            }
        }
    }

    fn mac(&self, key: &ShareKey, pw_hash: &str, issued: i64) -> Hmac<Sha256> {
        let mut m = Hmac::<Sha256>::new_from_slice(&self.0).expect("any key length");
        m.update(b"fp-share-unlock\0");
        for part in [key.as_str().as_bytes(), pw_hash.as_bytes()] {
            m.update(&(part.len() as u64).to_le_bytes());
            m.update(part);
        }
        m.update(&issued.to_le_bytes());
        m
    }

    /// A fresh cookie value for `key` whose password hash is `pw_hash`.
    pub fn issue(&self, key: &ShareKey, pw_hash: &str, now: i64) -> String {
        let tag = self.mac(key, pw_hash, now).finalize().into_bytes();
        let hex: String = tag.iter().map(|b| format!("{b:02x}")).collect();
        format!("v1.{now}.{hex}")
    }

    /// Does `value` unlock `key` (password hash `pw_hash`) at `now`? Constant-time compare.
    /// `ttl`: how long an unlock lasts (`shr-unlock`).
    pub fn verify(
        &self,
        key: &ShareKey,
        pw_hash: &str,
        value: &str,
        now: i64,
        ttl: Duration,
    ) -> bool {
        let mut it = value.splitn(3, '.');
        let (Some("v1"), Some(t), Some(hex)) = (it.next(), it.next(), it.next()) else {
            return false;
        };
        let Ok(issued) = t.parse::<i64>() else {
            return false;
        };
        // not from the future (a minute of clock slack), not older than the TTL
        if issued > now + 60 || now.saturating_sub(issued) > ttl.as_secs() as i64 {
            return false;
        }
        let Some(tag) = unhex(hex) else { return false };
        self.mac(key, pw_hash, issued).verify_slice(&tag).is_ok()
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() != 64 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn read_or_create(path: &Path) -> std::io::Result<[u8; 32]> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    match std::fs::read(path) {
        Ok(b) if b.len() == 32 => return Ok(b.try_into().expect("32 bytes")),
        Ok(_) => {
            return Err(std::io::Error::other(
                "not 32 bytes (delete it to make a new one)",
            ));
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        Err(_) => {}
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let k: [u8; 32] = rand::random();
    // create_new: two processes starting at once must not overwrite each other's key
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(&k)?;
    f.sync_all()?;
    Ok(k)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TTL: Duration = Duration::from_secs(7 * 24 * 3600);

    #[test]
    fn unlock_cookie_is_bound_to_share_password_and_time() {
        let d = tempfile::tempdir().unwrap();
        let k = UnlockKey::load(Some(d.path()));
        let (a, b) = (
            ShareKey::new("aaaabbbbcccc").unwrap(),
            ShareKey::new("ddddeeeeffff").unwrap(),
        );
        let t = 1_800_000_000;
        let v = k.issue(&a, "$argon2id$hash1", t);
        assert!(k.verify(&a, "$argon2id$hash1", &v, t + 10, TTL));
        assert!(
            !k.verify(&b, "$argon2id$hash1", &v, t, TTL),
            "another share"
        );
        assert!(
            !k.verify(&a, "$argon2id$hash2", &v, t, TTL),
            "password changed"
        );
        assert!(
            !k.verify(&a, "$argon2id$hash1", &v, t + TTL.as_secs() as i64 + 1, TTL),
            "too old"
        );
        assert!(
            !k.verify(&a, "$argon2id$hash1", &v, t - 3600, TTL),
            "from the future"
        );
        let forged = v.replacen("v1.1800000000", "v1.1800000500", 1);
        assert!(
            !k.verify(&a, "$argon2id$hash1", &forged, t + 600, TTL),
            "time is signed"
        );
        for junk in ["", "v1", "v1.x.y", "v2.1.00", &v[..v.len() - 2]] {
            assert!(!k.verify(&a, "$argon2id$hash1", junk, t, TTL), "{junk:?}");
        }
        // survives a restart: the same key file gives the same key
        let k2 = UnlockKey::load(Some(d.path()));
        assert!(k2.verify(&a, "$argon2id$hash1", &v, t + 10, TTL));
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(d.path().join(KEY_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        // without hist: a different key each time
        assert!(!UnlockKey::load(None).verify(&a, "$argon2id$hash1", &v, t + 10, TTL));
    }
}
