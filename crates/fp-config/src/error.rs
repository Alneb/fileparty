//! Config errors and warnings, always tied to a source location.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

/// Where a config line came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loc {
    pub file: Option<Arc<Path>>,
    /// 1-based; 0 = the whole file / not from a file (CLI).
    pub line: usize,
}

impl Loc {
    pub fn file(p: &Path) -> Loc {
        Loc {
            file: Some(Arc::from(p)),
            line: 0,
        }
    }
    pub const CLI: Loc = Loc {
        file: None,
        line: 0,
    };
}

impl fmt::Display for Loc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.file, self.line) {
            (None, _) => f.write_str("<command line>"),
            (Some(p), 0) => write!(f, "{}", p.display()),
            (Some(p), n) => write!(f, "{}:{n}", p.display()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ErrorKind {
    #[error("cannot read: {0}")]
    Io(String),
    #[error("include cycle")]
    IncludeCycle,
    #[error("includes nested too deep")]
    IncludeDepth,
    #[error("unknown section header {0:?}")]
    BadSection(String),
    #[error("line outside of any section")]
    NoSection,
    #[error("expected `name: value`")]
    ExpectedKeyValue,
    #[error("volume [{0}] has no filesystem path (it must be the first line after the header)")]
    VolumeWithoutPath(String),
    #[error("volume /{0} is where shares appear (`shr`); move one of them")]
    VolumeAtSharePrefix(String),
    #[error("volume [{0}] is defined twice")]
    DuplicateVolume(String),
    #[error("filesystem path must be absolute: {0:?}")]
    RelativePath(String),
    #[error("invalid permission letter {0:?} (allowed: rwmdgGhaA.)")]
    BadPerm(char),
    #[error("invalid name {name:?}: {why}")]
    BadName {
        name: String,
        why: crate::types::BadName,
    },
    #[error("group @{0} is not defined in [groups] (and no IdP groups header is configured)")]
    UndefinedGroup(String),
    #[error("{0} is not supported yet (per-user/per-group volumes)")]
    IdpVolume(String),
    #[error("option {key}: {why}")]
    BadValue { key: String, why: String },
    #[error("account {0} is defined twice")]
    DuplicateAccount(String),
    /// upstream silently enforces nothing then (its volume size comes from the index).
    #[error("volume /{0}: vmaxb and vmaxn count what the index holds; add e2ds")]
    QuotaWithoutIndex(String),
    /// upstream deletes nothing then (its upload times live in the index).
    #[error("volume /{0}: lifetime needs the index to know when files were uploaded; add e2ds")]
    LifetimeWithoutIndex(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub loc: Loc,
    pub kind: ErrorKind,
    /// The `% include` lines that led here, innermost first.
    pub included_from: Vec<Loc>,
}

impl ConfigError {
    pub fn new(loc: Loc, kind: ErrorKind) -> Self {
        ConfigError {
            loc,
            kind,
            included_from: Vec::new(),
        }
    }
    pub(crate) fn included_from(mut self, loc: Loc) -> Self {
        self.included_from.push(loc);
        self
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.loc, self.kind)?;
        for l in &self.included_from {
            write!(f, "\n  included from {l}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigError {}

/// Things that do not stop the server but the operator should see at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub loc: Loc,
    pub kind: WarningKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WarningKind {
    /// Not an option fileparty knows: probably a typo, or an upstream option not ported.
    UnknownOption(String),
    /// An upstream option that is understood but deliberately not (yet) implemented; the reason
    /// says what replaces it or which phase brings it.
    NotImplemented {
        key: String,
        reason: &'static str,
    },
    /// An upstream option that fileparty ignores on purpose because it would weaken security;
    /// the reason says what is done instead (see docs/SECURITY.md).
    Overridden {
        key: String,
        reason: &'static str,
    },
    UnknownVolflag {
        volume: String,
        flag: String,
    },
    /// `foo=bar` written where `foo: bar` was probably meant.
    EqualsInsteadOfColon(String),
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.loc)?;
        match &self.kind {
            WarningKind::UnknownOption(k) => write!(f, "unknown option {k:?} (ignored)"),
            WarningKind::NotImplemented { key, reason } => {
                write!(f, "{key}: not implemented ({reason})")
            }
            WarningKind::Overridden { key, reason } => {
                write!(f, "{key}: overridden for security ({reason})")
            }
            WarningKind::UnknownVolflag { volume, flag } => {
                write!(f, "volume [{volume}]: unknown volflag {flag:?} (ignored)")
            }
            WarningKind::EqualsInsteadOfColon(k) => write!(f, "{k:?}: did you mean `key: value`?"),
        }
    }
}
