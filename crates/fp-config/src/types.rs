//! Shared vocabulary: virtual paths, names, principals, permissions.
//!
//! These live here (the bottom crate) because the config parser produces them and every other
//! crate consumes them. Each type validates on construction, so code holding one never re-checks.

use std::fmt;

use bitflags::bitflags;

/// A normalised virtual (URL) path: segments joined by `/`, no leading or trailing slash, no
/// `.`/`..`/empty segments, no NUL. The root volume is the empty path.
///
/// `..` is collapsed and clamped at the root (what browsers and upstream do), so a `VPath` can
/// never name anything above the root; containment *inside* a volume is enforced again on the
/// filesystem by `fp-vfs` (openat2 `RESOLVE_BENEATH`).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct VPath(String);

/// Linux `PATH_MAX`: a longer path cannot name anything the server could open.
const MAX_PATH_LEN: usize = 4096;

impl VPath {
    pub const ROOT: VPath = VPath(String::new());
    /// Normalise an already percent-decoded path.
    ///
    /// Control characters (NUL, newline, ESC, DEL, C1…) are refused, not only NUL: every path a
    /// client can name passes through here (URL, `Destination`, `?move=`, JSON lists), and a
    /// newline in a path would forge lines in the access log and create folders that break
    /// shell tools. Upload *file* names are already refused the same way (up2k `check_name`).
    /// Upstream accepts them; files already on disk with such names are skipped in listings.
    pub fn parse(raw: &str) -> Result<VPath, BadName> {
        // Linux PATH_MAX: longer than this names nothing the server could open, and it bounds
        // the component walks in fp-vfs. Without it, one unauthenticated request can pick
        // quadratic work out of `abslink::rewrite_once`.
        if raw.len() > MAX_PATH_LEN {
            return Err(BadName::TooLong(MAX_PATH_LEN));
        }
        if raw.contains('\0') {
            return Err(BadName::Nul);
        }
        if let Some(c) = raw.chars().find(|c| c.is_control()) {
            return Err(BadName::Control(c));
        }
        let mut segs: Vec<&str> = Vec::new();
        for seg in raw.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    segs.pop();
                }
                s => segs.push(s),
            }
        }
        Ok(VPath(segs.join("/")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/').filter(|s| !s.is_empty())
    }

    /// `Some(rest)` if `self` is `prefix` or lies below it; `rest` is relative to `prefix`.
    pub fn strip_prefix(&self, prefix: &VPath) -> Option<&str> {
        if prefix.is_root() {
            return Some(&self.0);
        }
        let rest = self.0.strip_prefix(prefix.as_str())?;
        match rest.as_bytes().first() {
            None => Some(""),
            Some(b'/') => Some(&rest[1..]),
            Some(_) => None, // "/foo" is not a prefix of "/foobar"
        }
    }

    pub fn join(&self, rel: &str) -> Result<VPath, BadName> {
        VPath::parse(&format!("{}/{}", self.0, rel))
    }

    pub fn parent(&self) -> Option<VPath> {
        if self.is_root() {
            return None;
        }
        Some(VPath(
            self.0
                .rsplit_once('/')
                .map(|(p, _)| p.to_owned())
                .unwrap_or_default(),
        ))
    }

    /// The last segment (`""` for the root).
    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or("")
    }

    /// Any segment starts with a dot (dotfiles need the `.` permission).
    pub fn has_dot_segment(&self) -> bool {
        self.segments().any(|s| s.starts_with('.'))
    }
}

impl fmt::Display for VPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/{}", self.0)
    }
}

impl fmt::Debug for VPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VPath({self})")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BadName {
    #[error("contains a NUL byte")]
    Nul,
    #[error("contains the control character {0:?}")]
    Control(char),
    #[error("is empty")]
    Empty,
    #[error("contains the reserved character {0:?}")]
    Reserved(char),
    #[error("starts with the reserved prefix {0:?}")]
    ReservedPrefix(&'static str),
    #[error("is longer than {0} bytes")]
    TooLong(usize),
}

/// Characters that would be ambiguous in `accs:` lines, cookies or basic-auth.
const NAME_RESERVED: &[char] = &[',', ':', ' ', '\t', '\n', '\r', '\0', '/', '\\'];

fn check_name(s: &str) -> Result<(), BadName> {
    if s.is_empty() {
        return Err(BadName::Empty);
    }
    if let Some(c) = s
        .chars()
        .find(|c| NAME_RESERVED.contains(c) || c.is_control())
    {
        return Err(BadName::Reserved(c));
    }
    if s.starts_with('@') {
        return Err(BadName::ReservedPrefix("@"));
    }
    if s == "*" {
        return Err(BadName::Reserved('*'));
    }
    Ok(())
}

macro_rules! name_type {
    ($(#[$m:meta])* $t:ident) => {
        $(#[$m])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $t(String);
        impl $t {
            pub fn new(s: &str) -> Result<Self, BadName> {
                check_name(s)?;
                Ok(Self(s.to_owned()))
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl fmt::Display for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl fmt::Debug for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({:?})", stringify!($t), self.0)
            }
        }
    };
}

name_type!(
    /// An account name (from `[accounts]`, an IdP header, or later an API token's owner).
    UserName
);
name_type!(
    /// A group name (from `[groups]` or the IdP groups header).
    GroupName
);

/// Who an `accs:` rule applies to. Groups stay groups: they are matched against the requesting
/// identity's groups at request time instead of being expanded into user lists at parse time,
/// so IdP users and their header-supplied groups need no re-parse of the config.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Principal {
    /// `*`: everyone, signed in or not.
    Everyone,
    /// `@acct` (or whatever `grp-all` names): every signed-in user.
    AnyUser,
    User(UserName),
    Group(GroupName),
}

bitflags! {
    /// Volume permissions. The letters are upstream's (`accs:` syntax); the implications between
    /// them are applied once, in [`Perms::parse`], so a `Perms` value is always closed under them.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct Perms: u16 {
        /// `r`: list folders and read files.
        const READ = 1 << 0;
        /// `w`: upload, mkdir, create new files.
        const WRITE = 1 << 1;
        /// `m`: move/rename out of this volume.
        const MOVE = 1 << 2;
        /// `d`: delete.
        const DELETE = 1 << 3;
        /// `g`: download a file whose exact name is known (no listing).
        const GET = 1 << 4;
        /// `G`: like `g`, and uploaders get a filekey link back.
        const UPGET = 1 << 5;
        /// `h`: like `g`, and a folder GET serves its `index.html`.
        const HTML = 1 << 6;
        /// `a`: see uploader IPs, the control panel's volume list, and so on.
        const ADMIN = 1 << 7;
        /// `.`: see and use dotfiles/dotfolders.
        const DOT = 1 << 8;
    }
}

impl Perms {
    /// Parse an `accs:` key such as `rwmd`, `Ah`, `r.`. `A` means "everything except `h` and `G`"
    /// (upstream: `A` = `rwmdga.`). Implications: `r`, `h` and `G` each grant `g`.
    pub fn parse(s: &str) -> Result<Perms, char> {
        let mut p = Perms::empty();
        for c in s.chars() {
            p |= match c {
                'r' => Perms::READ,
                'w' => Perms::WRITE,
                'm' => Perms::MOVE,
                'd' => Perms::DELETE,
                'g' => Perms::GET,
                'G' => Perms::UPGET,
                'h' => Perms::HTML,
                'a' => Perms::ADMIN,
                '.' => Perms::DOT,
                'A' => Perms::all() - Perms::HTML - Perms::UPGET,
                other => return Err(other),
            };
        }
        if p.intersects(Perms::READ | Perms::HTML | Perms::UPGET) {
            p |= Perms::GET;
        }
        Ok(p)
    }

    /// The canonical letters, for logs and `?h&j`.
    pub fn letters(self) -> String {
        [
            (Perms::READ, 'r'),
            (Perms::WRITE, 'w'),
            (Perms::MOVE, 'm'),
            (Perms::DELETE, 'd'),
            (Perms::GET, 'g'),
            (Perms::UPGET, 'G'),
            (Perms::HTML, 'h'),
            (Perms::ADMIN, 'a'),
            (Perms::DOT, '.'),
        ]
        .iter()
        .filter(|(f, _)| self.contains(*f))
        .map(|(_, c)| *c)
        .collect()
    }
}

/// One `accs:` line, per principal: `rwmdh: @user` → `AccessRule { Group(user), rwmdhg }`.
/// A principal written with a leading `-` is a subtraction ([`Effect::Deny`]): its perms are
/// removed from the union (upstream's `accs: r: *, -@acct`).
///
/// Anything reading `rules` must match on `effect`: a deny rule's `perms` are what it takes
/// away, and reading them as a grant widens access (an enum, not a bool, so that is visible).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRule {
    pub principal: Principal,
    pub perms: Perms,
    pub effect: Effect,
}

/// Whether an [`AccessRule`] grants its perms or subtracts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Allow,
    Deny,
}

impl AccessRule {
    /// The perms this rule grants: none for a subtraction.
    pub fn granted(&self) -> Perms {
        match self.effect {
            Effect::Allow => self.perms,
            Effect::Deny => Perms::empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vpath_normalises_and_refuses_control_characters() {
        assert_eq!(VPath::parse("/a//./b/../c/").unwrap().as_str(), "a/c");
        assert_eq!(VPath::parse("../../etc").unwrap().as_str(), "etc");
        assert_eq!(VPath::parse("a\0b"), Err(BadName::Nul));
        for c in ['\n', '\r', '\t', '\u{1b}', '\u{7f}', '\u{85}'] {
            assert_eq!(
                VPath::parse(&format!("a{c}b")),
                Err(BadName::Control(c)),
                "{c:?}"
            );
        }
        assert!(VPath::parse("ünï cødé/日本").is_ok());
    }

    #[test]
    fn vpath_normalises_and_clamps() {
        assert_eq!(VPath::parse("/a//b/./c/").unwrap().as_str(), "a/b/c");
        assert_eq!(VPath::parse("/a/../../../etc").unwrap().as_str(), "etc");
        assert_eq!(VPath::parse("..").unwrap(), VPath::ROOT);
        assert!(VPath::parse("a\0b").is_err());
    }

    #[test]
    fn vpath_length_is_capped() {
        let long = "a/".repeat(2049); // 4098 bytes
        assert!(matches!(VPath::parse(&long), Err(BadName::TooLong(_))));
        assert!(VPath::parse(&"a/".repeat(2000)).is_ok());
    }

    #[test]
    fn vpath_prefix_respects_segment_boundaries() {
        let foo = VPath::parse("foo").unwrap();
        assert_eq!(VPath::parse("foo/x").unwrap().strip_prefix(&foo), Some("x"));
        assert_eq!(VPath::parse("foo").unwrap().strip_prefix(&foo), Some(""));
        assert_eq!(VPath::parse("foobar").unwrap().strip_prefix(&foo), None);
        assert_eq!(foo.strip_prefix(&VPath::ROOT), Some("foo"));
    }

    #[test]
    fn perms_implications() {
        assert_eq!(Perms::parse("r").unwrap(), Perms::READ | Perms::GET);
        assert_eq!(Perms::parse("h").unwrap(), Perms::HTML | Perms::GET);
        let a = Perms::parse("A").unwrap();
        assert!(a.contains(Perms::ADMIN | Perms::DOT | Perms::DELETE));
        assert!(!a.contains(Perms::HTML));
        assert_eq!(Perms::parse("Ah").unwrap(), a | Perms::HTML);
        assert_eq!(Perms::parse("rwx"), Err('x'));
        assert_eq!(Perms::parse("rwmdh").unwrap().letters(), "rwmdgh");
    }

    #[test]
    fn names_reject_ambiguous_characters() {
        assert!(UserName::new("alice").is_ok());
        assert!(UserName::new("a,b").is_err());
        assert!(UserName::new("@grp").is_err());
        assert!(UserName::new("*").is_err());
        assert!(GroupName::new("").is_err());
    }
}

#[cfg(test)]
mod every_path {
    use super::VPath;

    /// `VPath::parse` tells apart only `/`, `.`, control characters and everything else, so one
    /// of each, in every order up to eight long, is every case there is. What comes out has no
    /// empty, `.` or `..` part (it can never climb above the root), and parsing it again changes
    /// nothing (a path that was checked once stays the path used).
    #[test]
    fn parsed_paths_are_normal_and_cannot_climb() {
        const KINDS: [u8; 4] = *b"/.a\n";
        for len in 0..=8u32 {
            for mut n in 0..KINDS.len().pow(len) {
                let mut raw = String::new();
                for _ in 0..len {
                    raw.push(KINDS[n % KINDS.len()] as char);
                    n /= KINDS.len();
                }
                match VPath::parse(&raw) {
                    Ok(p) => {
                        let s = p.as_str();
                        assert!(!raw.contains('\n'), "{raw:?}");
                        assert!(
                            s.is_empty() || s.split('/').all(|x| !matches!(x, "" | "." | "..")),
                            "{raw:?} -> {s:?}"
                        );
                        assert_eq!(VPath::parse(s).as_ref(), Ok(&p), "{raw:?}");
                    }
                    Err(_) => assert!(raw.contains('\n'), "{raw:?}"),
                }
            }
        }
    }
}
