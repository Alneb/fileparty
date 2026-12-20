//! fp-config: copyparty's config format (`[global]`, `[accounts]`, `[groups]`, `[/vpath]` with
//! `accs:` and `flags:`), parsed into typed values.
//!
//! Compatible with upstream config files (a real deployment's config is a regression test, tests/homelab.rs); the result is
//! a plain immutable [`Config`] value. Nothing here touches the filesystem beyond reading the
//! config, so building a VFS snapshot (fp-vfs) and authenticating (fp-auth) are separate steps.

pub mod error;
pub mod global;
mod parse;
#[cfg(kani)]
mod proofs;
pub mod secrets;
pub mod source;
pub mod types;
pub mod volflags;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

pub use error::{ConfigError, ErrorKind, Loc, Warning, WarningKind};
pub use global::{
    Acode, DlList, Global, Log, LogColor, Mp3Quality, Stats, StockUi, Switch304, Wopi, WopiCrt,
};
pub use types::{AccessRule, Effect, GroupName, Perms, Principal, UserName, VPath};
pub use volflags::{
    Containment, DuWho, Naming, NewFiles, Percent, PregenSet, Scrub, SizeRange, Spectro, TailWho,
    UploadLimits, VolFlags, Window, ZipLimits, ZipWho,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub global: Global,
    pub accounts: Vec<Account>,
    /// `[groups]`: group → members. Membership is looked up at request time.
    pub groups: BTreeMap<GroupName, BTreeSet<UserName>>,
    /// In config order; vpaths are unique.
    pub volumes: Vec<Volume>,
    /// `[tokens]`: API tokens declared in the config, their secrets in files (secrets.rs).
    pub tokens: Vec<DeclaredToken>,
    pub warnings: Vec<Warning>,
}

/// An API token declared in `[tokens]` (docs/AUTOMATION.md): fixed by the config, not
/// revocable in the UI; its text lives in the file `secret` (generated when missing).
#[derive(Clone, PartialEq, Eq)]
pub struct DeclaredToken {
    pub name: String,
    pub owner: UserName,
    pub perms: Perms,
    /// Folders it is limited to; empty = everywhere the owner may go.
    pub paths: Vec<VPath>,
    pub secret: PathBuf,
    /// The token text, once [`Config::resolve_secrets`] has read (or made) the file.
    pub text: Option<String>,
}

impl fmt::Debug for DeclaredToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeclaredToken")
            .field("name", &self.name)
            .field("owner", &self.owner)
            .field("perms", &self.perms)
            .field("paths", &self.paths)
            .field("secret", &self.secret)
            .finish_non_exhaustive()
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        parse::parse(&source::read(path)?)
    }

    /// Reads every secret kept in a file (`file:` passwords, `[tokens]` secrets), generating
    /// missing ones where the server may write (secrets.rs). Call once after loading, before the
    /// config is used; `Secret::File` does not authenticate anyone until then.
    pub fn resolve_secrets(&mut self) -> Result<(), secrets::SecretError> {
        use secrets::{SecretKind, read_or_create};
        for a in &mut self.accounts {
            if let Secret::File(p) = &a.secret {
                a.secret = Secret::Plain(read_or_create(p, SecretKind::Password)?.0);
            }
        }
        for t in &mut self.tokens {
            t.text = Some(read_or_create(&t.secret, SecretKind::Token)?.0);
        }
        Ok(())
    }

    pub fn from_str(name: &str, text: &str) -> Result<Config, ConfigError> {
        parse::parse(&source::from_str(name, text)?)
    }

    /// Config files (or folders) in order, then `extra` (named `extra_name` in messages: the
    /// options given on the command line), read as one config.
    pub fn load_with(
        paths: &[PathBuf],
        extra_name: &str,
        extra: &str,
    ) -> Result<Config, ConfigError> {
        let mut lines = Vec::new();
        for p in paths {
            lines.extend(source::read(p)?);
        }
        lines.extend(source::from_str(extra_name, extra)?);
        parse::parse(&lines)
    }

    /// Config groups `user` belongs to.
    pub fn groups_of<'a>(&'a self, user: &'a UserName) -> impl Iterator<Item = &'a GroupName> + 'a {
        self.groups
            .iter()
            .filter(move |(_, m)| m.contains(user))
            .map(|(g, _)| g)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub name: UserName,
    pub secret: Secret,
}

/// An account password as written in the config.
#[derive(Clone, PartialEq, Eq)]
pub enum Secret {
    /// Plain text; fp-auth hashes it at load and keeps only the hash.
    Plain(String),
    /// An argon2 PHC string (`$argon2id$…`), what fileparty itself generates.
    Phc(String),
    /// Upstream's `+…` hash (static global salt); verified with `ah-alg`/`ah-salt`.
    Legacy(String),
    /// `file:/path`: the password is in that file (read, or generated, by
    /// [`Config::resolve_secrets`]; until then it matches nothing).
    File(PathBuf),
}

impl Secret {
    fn parse(s: &str) -> Secret {
        if let Some(p) = s.strip_prefix("file:").filter(|p| p.starts_with('/')) {
            Secret::File(PathBuf::from(p))
        } else if s.starts_with("$argon2") {
            Secret::Phc(s.to_owned())
        } else if s.starts_with('+') && s.len() == 33 {
            Secret::Legacy(s.to_owned())
        } else {
            Secret::Plain(s.to_owned())
        }
    }
}

/// Never prints the secret (configs end up in logs and panics).
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Secret::Plain(_) => "Plain(<redacted>)",
            Secret::Phc(_) => "Phc(<redacted>)",
            Secret::Legacy(_) => "Legacy(<redacted>)",
            Secret::File(_) => "File(<path>)",
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Volume {
    pub vpath: VPath,
    /// Absolute filesystem path (not canonicalised here: the disk may be absent at parse time).
    pub path: PathBuf,
    pub rules: Vec<AccessRule>,
    /// Effective flags: defaults, then `[global]`, then the volume's `flags:`.
    pub flags: VolFlags,
    pub loc: Loc,
}
