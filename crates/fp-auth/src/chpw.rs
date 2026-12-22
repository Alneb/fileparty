//! Users changing their own password (upstream `--chpw`), off unless `chpw` is set.
//!
//! The store is a small JSON file (upstream: `chpw.json`; ours `<hist>/fileparty-chpw.json` or
//! `chpw-db`), one entry per changed account:
//! `{user, orig, new}`: `new` is the argon2 PHC hash of the new password, `orig` an argon2 hash of
//! the account's password *as written in the config* when the change was made.
//!
//! As upstream, a changed password only applies while the config still has the password it had
//! when the user changed it: an admin who edits the config password resets the account (the
//! entry is ignored). Upstream keeps `orig` (and, without `ah-alg`, the new password) in plain
//! text; here both are argon2 hashes, so the file leaks no password.
//!
//! The file is rewritten atomically (temp file + rename, mode 0600) under a process-wide lock.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use fp_config::{Account, Secret, UserName};

use crate::password::{Accounts, MAX_PASSWORD_LEN, hash_password};

/// Serialises read-modify-write of the store across snapshots (one process, one file).
static STORE_LOCK: Mutex<()> = Mutex::new(());

/// `chpw` on, with its settings resolved.
#[derive(Debug, Clone)]
pub struct Policy {
    pub db: PathBuf,
    /// `chpw-len` (default 8).
    pub min_len: usize,
    /// `chpw-no`: accounts that may not change their password.
    pub deny: BTreeSet<UserName>,
}

/// Why a change was refused. The messages are upstream's (the stock UI shows them).
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ChpwError {
    #[error("feature disabled in server config")]
    Disabled,
    /// Anonymous, or an identity without a config account (e.g. IdP-only users).
    #[error("not logged in")]
    NotAnAccount,
    #[error("not allowed for this account")]
    Denied,
    #[error("minimum password length: {0} characters")]
    TooShort(usize),
    #[error("maximum password length: {0} characters")]
    TooLong(usize),
    #[error("that's already your password my dude")]
    Same,
    /// Another account has this password: with password-only logins it would be ambiguous.
    #[error("password is taken")]
    Taken,
    #[error("could not save the password: {0}")]
    Store(String),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Entry {
    user: String,
    orig: String,
    new: String,
}

/// The config's password for an account, as written (the thing `orig` fingerprints).
fn as_written(s: &Secret) -> &str {
    match s {
        Secret::Plain(p) | Secret::Phc(p) | Secret::Legacy(p) => p,
        // never reached after resolve_secrets (it turns files into Plain); the path is stable
        Secret::File(p) => p.to_str().unwrap_or(""),
    }
}

fn verify_phc(phc: &str, pw: &str) -> bool {
    crate::password::verify_phc(phc, pw)
}

fn load(path: &Path) -> Result<Vec<Entry>, String> {
    match std::fs::read_to_string(path) {
        Ok(s) if s.trim().is_empty() => Ok(Vec::new()),
        Ok(s) => serde_json::from_str(&s).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn save(path: &Path, entries: &[Entry]) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(err)?;
    let body = serde_json::to_vec_pretty(entries).map_err(|e| e.to_string())?;
    f.write_all(&body).map_err(err)?;
    f.sync_all().map_err(err)?;
    std::fs::rename(&tmp, path).map_err(err)
}

/// At config load: apply every stored change whose `orig` still matches the config. Blocking
/// (one argon2 verify per changed account). Problems are logged, never fatal: the worst case is
/// that the config passwords apply.
pub(crate) fn apply(p: &Policy, accounts: &[Account], acc: &Accounts) {
    let entries = match load(&p.db) {
        Ok(e) => e,
        Err(e) => {
            tracing::error!("chpw: cannot read the password store, config passwords apply: {e}");
            return;
        }
    };
    let (mut changed, mut reset) = (0, Vec::new());
    for e in &entries {
        let Some(a) = accounts.iter().find(|a| a.name.as_str() == e.user) else {
            continue; // an account that no longer exists
        };
        if !verify_phc(&e.orig, as_written(&a.secret)) {
            reset.push(e.user.as_str()); // the admin changed the config password since
            continue;
        }
        match acc.set_override(&a.name, &e.new) {
            Ok(()) => changed += 1,
            Err(err) => tracing::error!(user = e.user, "chpw: bad stored hash, ignored: {err}"),
        }
    }
    tracing::info!(
        changed,
        reset_by_config = reset.join(","),
        "chpw: {} account(s) use a changed password",
        changed
    );
}

/// Change `user`'s password. Blocking (argon2, file I/O). On success the new password works at
/// once, the old one no longer does (the bare-password cache is cleared); the caller ends the
/// account's other sessions.
pub(crate) fn change(
    p: Option<&Policy>,
    accounts: &[Account],
    acc: &Accounts,
    user: Option<&UserName>,
    new: &str,
) -> Result<(), ChpwError> {
    let p = p.ok_or(ChpwError::Disabled)?;
    let user = user.ok_or(ChpwError::NotAnAccount)?;
    let a = accounts
        .iter()
        .find(|a| &a.name == user)
        .ok_or(ChpwError::NotAnAccount)?;
    if p.deny.contains(user) {
        return Err(ChpwError::Denied);
    }
    let n = new.chars().count();
    if n < p.min_len {
        return Err(ChpwError::TooShort(p.min_len));
    }
    if new.len() > MAX_PASSWORD_LEN {
        return Err(ChpwError::TooLong(MAX_PASSWORD_LEN));
    }
    if acc.verify(user, new) {
        return Err(ChpwError::Same);
    }
    if acc.find_by_password(new).is_some() {
        return Err(ChpwError::Taken);
    }
    let store = |e: String| ChpwError::Store(e);
    let entry = Entry {
        user: user.as_str().to_owned(),
        orig: hash_password(as_written(&a.secret)).map_err(store)?,
        new: hash_password(new).map_err(store)?,
    };
    {
        let _g = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = load(&p.db).map_err(store)?;
        all.retain(|e| e.user != entry.user);
        all.push(entry.clone());
        save(&p.db, &all).map_err(store)?;
    }
    acc.set_override(user, &entry.new).map_err(store)?;
    tracing::info!(user = user.as_str(), "chpw: password changed");
    Ok(())
}
