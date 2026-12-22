//! Shares: links to one folder (or a few files of one folder) under the share prefix
//! (`/<shr>/<key>/…`), with their own permissions.
//!
//! Upstream mounts each share as a synthetic VFS node whose `get_dbv` is swapped for a function
//! that maps back to the source volume; recursive operations that re-resolve in volume space then
//! fail or check the wrong permissions (its folder move/copy/delete in shares is broken, which a
//! downstream AST patch worked around). Here a share resolves to an ordinary [`Resolved`] of the
//! source volume with a [`View`]: every file access is opened *beneath the shared folder* (the
//! jail) by the kernel, permissions are the share's, and paths shown to the client are mapped
//! back into share space. Recursive operations therefore need no share special case, and nothing
//! — `..`, symlinks, a move or copy destination — can leave the shared folder.
//!
//! Checked on every request (upstream: at reload): expiry, and that the owner still holds every
//! permission the share grants on its source.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, RwLock};

use crate::{GroupName, Identity, Perms, RelPath, UserName, VPath};

/// What a share may grant (upstream's `rwmdg.`).
pub const GRANTABLE: Perms = Perms::READ
    .union(Perms::WRITE)
    .union(Perms::MOVE)
    .union(Perms::DELETE)
    .union(Perms::GET)
    .union(Perms::DOT);

/// A share key: `[0-9A-Za-z_-]`, 1–64 characters (the URL segment after the share prefix).
///
/// The charset alone keeps every key apart from the server's own names under the prefix: no key
/// can be `.cpr` (where share pages load the app from, `/<shr>/.cpr/ui/…`), or anything else
/// starting with a dot.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ShareKey(String);

/// Why a key a client chose for a new share is refused ([`ShareKey::chosen`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WeakKey {
    #[error("use 1–{} of A-Z a-z 0-9 _ -", ShareKey::MAX_LEN)]
    Charset,
    #[error(
        "too short: a chosen key needs at least {min} characters (or leave it empty for a random one)"
    )]
    TooShort { min: usize },
    /// Too few different characters (`aaaaaaaaaaaa`, `abababababab`) or only digits (a date, a
    /// phone number): guessable whatever the length.
    #[error(
        "too easy to guess: use at least {distinct} different characters, not only digits (or leave it empty for a random one)"
    )]
    TooPlain { distinct: usize },
}

impl ShareKey {
    pub const MAX_LEN: usize = 64;
    /// Different characters a chosen key needs at the default length (see [`WeakKey::TooPlain`];
    /// a lower `shr-kmin` lowers it to half the length).
    pub const MIN_DISTINCT: usize = 6;

    /// A key **as stored or requested** (database rows, URLs): only the charset is checked, so
    /// shares imported from upstream (whose keys may be short) keep working. New keys go through
    /// [`ShareKey::chosen`] or [`ShareKey::random`].
    pub fn new(s: &str) -> Option<ShareKey> {
        let ok = !s.is_empty()
            && s.len() <= Self::MAX_LEN
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        ok.then(|| ShareKey(s.to_owned()))
    }

    /// A key a client picked for a **new** share (`shr-kmin` = `min_len`): the charset, a
    /// minimum length, and not trivially guessable. A share key is the only secret of a public
    /// link, so a short or plain one is a link anyone can enumerate.
    pub fn chosen(s: &str, min_len: usize) -> Result<ShareKey, WeakKey> {
        let k = ShareKey::new(s).ok_or(WeakKey::Charset)?;
        if s.len() < min_len {
            return Err(WeakKey::TooShort { min: min_len });
        }
        let distinct: BTreeSet<u8> = s.bytes().collect();
        let need = Self::MIN_DISTINCT.min(min_len.div_ceil(2));
        if distinct.len() < need || s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(WeakKey::TooPlain { distinct: need });
        }
        Ok(k)
    }

    /// A fresh random key (16 characters, ~95 bits) for a share created without one.
    pub fn random() -> ShareKey {
        const ALPHABET: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let seed: [u8; 16] = rand::random();
        ShareKey(
            seed.iter()
                .map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char)
                .collect(),
        )
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    pub key: ShareKey,
    /// The shared folder; for a file share, the folder holding the files.
    pub src: VPath,
    /// A file share: only these names (in `src`) are visible. `None`: the whole folder.
    pub files: Option<BTreeSet<String>>,
    /// Always a subset of [`GRANTABLE`].
    pub perms: Perms,
    /// PHC hash of the share password; `None` = public link.
    pub pw: Option<String>,
    pub owner: UserName,
    /// The owner's groups when the share was created: the per-request owner check uses them, so
    /// an IdP user whose access comes from a group keeps working shares between logins.
    pub owner_groups: BTreeSet<GroupName>,
    /// Unix seconds.
    pub created: i64,
    /// Unix seconds; `None` = never.
    pub expires: Option<i64>,
}

impl Share {
    pub fn expired(&self, now: i64) -> bool {
        self.expires.is_some_and(|t| t <= now)
    }

    /// What `id` may do through this share (before the owner and expiry checks).
    pub fn perms_for(&self, id: &Identity) -> Perms {
        if self.pw.is_none() || id.share.as_ref() == Some(&self.key) {
            self.perms
        } else {
            Perms::empty()
        }
    }
}

/// The live share table. Outlives config snapshots (like sessions); the server loads it from
/// the share database at startup and keeps both in step.
#[derive(Debug, Default)]
pub struct Shares {
    map: RwLock<HashMap<ShareKey, Arc<Share>>>,
}

impl Shares {
    pub fn new() -> Arc<Shares> {
        Arc::new(Shares::default())
    }

    pub fn get(&self, key: &str) -> Option<Arc<Share>> {
        let key = ShareKey::new(key)?;
        self.map.read().unwrap().get(&key).cloned()
    }

    /// Insert; `false` (nothing changed) if the key is taken.
    pub fn insert(&self, s: Share) -> bool {
        let mut m = self.map.write().unwrap();
        if m.contains_key(&s.key) {
            return false;
        }
        m.insert(s.key.clone(), Arc::new(s));
        true
    }

    /// Insert or replace (edits, loading).
    pub fn put(&self, s: Share) {
        self.map.write().unwrap().insert(s.key.clone(), Arc::new(s));
    }

    pub fn remove(&self, key: &ShareKey) -> Option<Arc<Share>> {
        self.map.write().unwrap().remove(key)
    }

    pub fn all(&self) -> Vec<Arc<Share>> {
        let mut v: Vec<_> = self.map.read().unwrap().values().cloned().collect();
        v.sort_by(|a, b| a.key.cmp(&b.key));
        v
    }
}

/// How a [`crate::Resolved`] reached through a share sees its volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub key: ShareKey,
    /// The share's root as the client sees it (`/<shr>/<key>`).
    pub mount: VPath,
    /// The shared folder, relative to the volume root: every open happens beneath it.
    pub jail: RelPath,
    /// A file share's names (directly in the jail).
    pub files: Option<BTreeSet<String>>,
    /// Volume-relative paths where other volumes are mounted below the share: never shown.
    pub hidden: BTreeSet<String>,
}

impl View {
    /// `rel` (volume-relative) inside the jail → the path relative to the jail.
    pub fn inner<'a>(&self, rel: &'a str) -> Option<&'a str> {
        let jail = self.jail.as_str();
        if jail.is_empty() {
            return Some(rel);
        }
        let rest = rel.strip_prefix(jail)?;
        if rest.is_empty() {
            Some("")
        } else {
            rest.strip_prefix('/')
        }
    }

    /// May a file share show `inner` (relative to the jail)?
    pub fn file_visible(&self, inner: &str) -> bool {
        match &self.files {
            None => true,
            Some(f) => inner.is_empty() || f.contains(inner),
        }
    }
}
