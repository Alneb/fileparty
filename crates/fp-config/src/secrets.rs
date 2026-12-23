//! Secrets kept in files (docs/CONFIGURATION.md), so a deployment (NixOS, sops-nix, agenix, Docker
//! secrets) manages files and the config holds only paths:
//! - an account password `file:/path` (`[accounts]  ed: file:/run/secrets/fileparty/ed-pw`);
//! - a declared API token's `secret: /path` (`[tokens]`).
//!
//! A file that exists is read (surrounding whitespace dropped). A file that does not exist is
//! **generated** — a strong random password, or a `fpt_…` token — written 0600 with any missing
//! parent folders 0700, and its path (never its content) is logged. A path the server cannot
//! write (a read-only `/run/secrets` that sops-nix or agenix owns) is an error that says so:
//! such files must come from the secret manager, while generated ones belong in a writable
//! state folder (`/var/lib/fileparty/secrets/…`).

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind as IoKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use base64::Engine;

/// What a secret file holds (decides what is generated, and what is accepted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    Password,
    Token,
}

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("{path}: cannot read the secret: {err}")]
    Read { path: PathBuf, err: std::io::Error },
    #[error(
        "{path} does not exist and cannot be created ({err}). If a secret manager owns that folder \
         (sops-nix, agenix: /run/secrets is read-only), create the file there; or point the config \
         at a folder this server may write, e.g. /var/lib/fileparty/secrets/, and it is generated"
    )]
    Create { path: PathBuf, err: std::io::Error },
    #[error("{path}: the file is empty")]
    Empty { path: PathBuf },
    #[error(
        "{path}: not a token (it must look like fpt_<12 hex>_<secret>); delete the file to have one \
         generated, or make one with: echo \"fpt_$(openssl rand -hex 6)_$(openssl rand -hex 32)\""
    )]
    NotAToken { path: PathBuf },
}

/// A fresh secret of `kind`: a 32-character password, or a token (`fpt_` + 12 hex + 43 base64url).
pub fn generate(kind: SecretKind) -> String {
    let b64 = |n: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(n);
    match kind {
        SecretKind::Password => b64(&rand::random::<[u8; 24]>()),
        SecretKind::Token => {
            let id: String = rand::random::<[u8; 6]>()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            format!("fpt_{id}_{}", b64(&rand::random::<[u8; 32]>()))
        }
    }
}

/// Whether `s` has the token shape (`fpt_<12 hex>_<secret of 16–100 safe characters>`).
pub fn is_token(s: &str) -> bool {
    let Some((id, secret)) = s.strip_prefix("fpt_").and_then(|r| r.split_once('_')) else {
        return false;
    };
    id.len() == 12
        && id.bytes().all(|b| b.is_ascii_hexdigit())
        && (16..=100).contains(&secret.len())
        && secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The secret in `path`, generating it first when the file is missing. Returns the secret and
/// whether it was just generated.
pub fn read_or_create(path: &Path, kind: SecretKind) -> Result<(String, bool), SecretError> {
    match fs::read_to_string(path) {
        Ok(s) => {
            let s = s.trim().to_owned();
            if s.is_empty() {
                return Err(SecretError::Empty { path: path.into() });
            }
            if kind == SecretKind::Token && !is_token(&s) {
                return Err(SecretError::NotAToken { path: path.into() });
            }
            if let Ok(m) = fs::metadata(path)
                && m.permissions().mode() & 0o007 != 0
            {
                tracing::warn!(
                    "{}: anyone on this machine can read this secret (chmod o-rwx)",
                    path.display()
                );
            }
            Ok((s, false))
        }
        Err(e) if e.kind() == IoKind::NotFound => {
            let created = (|| {
                if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                    fs::DirBuilder::new()
                        .recursive(true)
                        .mode(0o700)
                        .create(dir)?;
                }
                let s = generate(kind);
                let mut f = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path)?;
                f.write_all(s.as_bytes())?;
                f.write_all(b"\n")?;
                f.sync_all()?;
                Ok::<_, std::io::Error>(s)
            })();
            match created {
                Ok(s) => {
                    tracing::info!("generated the secret {}", path.display());
                    Ok((s, true))
                }
                // another instance made it between our read and create: use theirs
                Err(e) if e.kind() == IoKind::AlreadyExists => read_or_create(path, kind),
                Err(err) => Err(SecretError::Create {
                    path: path.into(),
                    err,
                }),
            }
        }
        Err(err) => Err(SecretError::Read {
            path: path.into(),
            err,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_once_then_reads() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("deep/er/ship.token");
        let (a, made) = read_or_create(&p, SecretKind::Token).unwrap();
        assert!(made && is_token(&a), "{a}");
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(p.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let (b, made) = read_or_create(&p, SecretKind::Token).unwrap();
        assert!(!made && a == b);
        let (pw, _) = read_or_create(&d.path().join("al-pw"), SecretKind::Password).unwrap();
        assert_eq!(pw.len(), 32);
    }

    #[test]
    fn refuses_what_it_cannot_use() {
        let d = tempfile::tempdir().unwrap();
        let bad = d.path().join("x.token");
        fs::write(&bad, "hunter2\n").unwrap();
        assert!(matches!(
            read_or_create(&bad, SecretKind::Token),
            Err(SecretError::NotAToken { .. })
        ));
        let empty = d.path().join("e");
        fs::write(&empty, "\n").unwrap();
        assert!(matches!(
            read_or_create(&empty, SecretKind::Password),
            Err(SecretError::Empty { .. })
        ));
        // a read-only folder (as /run/secrets under sops-nix): a clear error, nothing written
        let ro = d.path().join("ro");
        fs::create_dir(&ro).unwrap();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o500)).unwrap();
        let e = read_or_create(&ro.join("ed-pw"), SecretKind::Password).unwrap_err();
        assert!(
            matches!(e, SecretError::Create { .. })
                && e.to_string().contains("/var/lib/fileparty/secrets"),
            "{e}"
        );
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(is_token(&generate(SecretKind::Token)) && !is_token("fpt_xyz_abc"));
    }
}
