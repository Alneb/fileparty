//! Section/line structure of the config format → [`Config`].
//!
//! Single pass that only records; references between sections (groups named in `accs:`, the
//! `grp-all` name, global volflag defaults) are resolved in [`finish`] once everything is read,
//! so sections may come in any order.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::error::{ConfigError, ErrorKind, Loc, Warning, WarningKind};
use crate::global::{Global, Outcome};
use crate::source::Line;
use crate::types::{AccessRule, Effect, GroupName, Perms, Principal, UserName, VPath};
use crate::volflags::{self, VolFlag, VolFlags};
use crate::{Account, Config, DeclaredToken, Secret, Volume};

enum Section {
    None,
    Global,
    Accounts,
    Groups,
    /// `[tokens]`: the token being described (index into `tokens`), if any yet.
    Tokens(Option<usize>),
    /// Index into `vols`; which part of the volume block we are in.
    Volume(usize, VolPart),
}

#[derive(Clone, Copy, PartialEq)]
enum VolPart {
    /// Right after `[/vpath]`: the next line is the filesystem path.
    Path,
    Accs,
    Flags,
}

/// A `[tokens]` entry as written (checked complete at the end).
struct RawToken {
    name: String,
    loc: Loc,
    owner: Option<UserName>,
    perms: Perms,
    paths: Vec<VPath>,
    secret: Option<PathBuf>,
}

/// A volume as written, before the global defaults are known.
struct RawVolume {
    vpath: VPath,
    loc: Loc,
    path: Option<PathBuf>,
    /// Principals still as written (`@name`), resolved in `finish`.
    accs: Vec<(Loc, Perms, String)>,
    flags: Vec<VolFlag>,
}

pub(crate) fn parse(lines: &[Line]) -> Result<Config, ConfigError> {
    let mut global = Global::default();
    let mut warnings = Vec::new();
    let mut accounts: Vec<Account> = Vec::new();
    let mut groups: BTreeMap<GroupName, BTreeSet<UserName>> = BTreeMap::new();
    let mut vols: Vec<RawVolume> = Vec::new();
    let mut tokens: Vec<RawToken> = Vec::new();
    let mut sec = Section::None;

    for line in lines {
        let err = |kind| ConfigError::new(line.loc.clone(), kind);
        let ln = line
            .text
            .strip_suffix(':')
            .filter(|l| l.starts_with('['))
            .unwrap_or(&line.text);

        if ln.starts_with('[') {
            check_volume_complete(&sec, &vols)?;
            sec = section_header(ln, &line.loc, &mut vols)?;
            continue;
        }

        match &mut sec {
            Section::None => return Err(err(ErrorKind::NoSection)),
            Section::Global => {
                for (k, v) in split_kv(ln) {
                    if k.contains('=') {
                        warnings.push(Warning {
                            loc: line.loc.clone(),
                            kind: WarningKind::EqualsInsteadOfColon(k.into()),
                        });
                    }
                    let key = normalise_key(k.trim_start_matches('-'));
                    match global.set(&key, v).map_err(|why| {
                        err(ErrorKind::BadValue {
                            key: key.clone(),
                            why,
                        })
                    })? {
                        Outcome::Set => {}
                        Outcome::Warn(kind) => warnings.push(Warning {
                            loc: line.loc.clone(),
                            kind,
                        }),
                    }
                }
            }
            Section::Accounts => {
                let (u, p) = ln
                    .split_once(':')
                    .ok_or_else(|| err(ErrorKind::ExpectedKeyValue))?;
                let name = user(u.trim(), &line.loc)?;
                if accounts.iter().any(|a| a.name == name) {
                    return Err(err(ErrorKind::DuplicateAccount(name.to_string())));
                }
                accounts.push(Account {
                    name,
                    secret: Secret::parse(p.trim()),
                });
            }
            Section::Tokens(cur) => {
                let (k, v) = ln
                    .split_once(':')
                    .ok_or_else(|| err(ErrorKind::ExpectedKeyValue))?;
                let (k, v) = (k.trim(), v.trim());
                let bad = |why: String| {
                    err(ErrorKind::BadValue {
                        key: format!("[tokens] {k}"),
                        why,
                    })
                };
                if v.is_empty() {
                    // `name:` starts a token
                    if k.is_empty() || k.len() > 64 || tokens.iter().any(|t| t.name == k) {
                        return Err(bad("a token needs a unique name (1–64 characters)".into()));
                    }
                    tokens.push(RawToken {
                        name: k.to_owned(),
                        loc: line.loc.clone(),
                        owner: None,
                        perms: Perms::empty(),
                        paths: Vec::new(),
                        secret: None,
                    });
                    *cur = Some(tokens.len() - 1);
                    continue;
                }
                let t = cur
                    .and_then(|i| tokens.get_mut(i))
                    .ok_or_else(|| bad("a `name:` line must come first".into()))?;
                match k {
                    "owner" => t.owner = Some(user(v, &line.loc)?),
                    "perms" => t.perms = Perms::parse(v).map_err(|c| err(ErrorKind::BadPerm(c)))?,
                    "paths" => {
                        t.paths = v
                            .split(',')
                            .map(str::trim)
                            .filter(|p| !p.is_empty())
                            .map(|p| {
                                VPath::parse(p).map_err(|why| {
                                    err(ErrorKind::BadName {
                                        name: p.into(),
                                        why,
                                    })
                                })
                            })
                            .collect::<Result<_, _>>()?
                    }
                    "secret" if v.starts_with('/') => t.secret = Some(PathBuf::from(v)),
                    "secret" => return Err(bad("the secret file needs an absolute path".into())),
                    _ => return Err(bad("expected owner, perms, paths or secret".into())),
                }
            }
            Section::Groups => {
                let (g, members) = ln
                    .split_once(':')
                    .ok_or_else(|| err(ErrorKind::ExpectedKeyValue))?;
                let g = GroupName::new(g.trim()).map_err(|why| {
                    err(ErrorKind::BadName {
                        name: g.trim().into(),
                        why,
                    })
                })?;
                let set = groups.entry(g).or_default();
                for m in members.split(',').map(str::trim).filter(|m| !m.is_empty()) {
                    set.insert(user(m, &line.loc)?);
                }
            }
            Section::Volume(i, part) => {
                let v = &mut vols[*i];
                match ln {
                    "accs:" => *part = VolPart::Accs,
                    "flags:" => *part = VolPart::Flags,
                    _ => match *part {
                        VolPart::Path => {
                            if !ln.starts_with('/') {
                                return Err(err(ErrorKind::RelativePath(ln.into())));
                            }
                            v.path = Some(PathBuf::from(ln));
                            *part = VolPart::Accs; // upstream also accepts accs right after the path
                        }
                        VolPart::Accs => {
                            let (perms, who) = ln
                                .split_once(':')
                                .ok_or_else(|| err(ErrorKind::ExpectedKeyValue))?;
                            let perms = Perms::parse(perms.trim())
                                .map_err(|c| err(ErrorKind::BadPerm(c)))?;
                            let who: Vec<&str> = who
                                .split(',')
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .collect();
                            for w in if who.is_empty() { vec!["*"] } else { who } {
                                v.accs.push((line.loc.clone(), perms, w.to_owned()));
                            }
                        }
                        VolPart::Flags => {
                            for (k, val) in split_kv(ln) {
                                let key = normalise_flag(k);
                                match volflags::parse(&key, val).map_err(|why| {
                                    err(ErrorKind::BadValue {
                                        key: key.clone(),
                                        why,
                                    })
                                })? {
                                    Some(f) => v.flags.push(f),
                                    None => warnings.push(Warning {
                                        loc: line.loc.clone(),
                                        kind: WarningKind::UnknownVolflag {
                                            volume: v.vpath.to_string(),
                                            flag: key,
                                        },
                                    }),
                                }
                            }
                        }
                    },
                }
            }
        }
    }
    check_volume_complete(&sec, &vols)?;
    let tokens = tokens
        .into_iter()
        .map(|t| {
            let need = |what: &str| {
                ConfigError::new(
                    t.loc.clone(),
                    ErrorKind::BadValue {
                        key: format!("[tokens] {}", t.name),
                        why: format!("needs `{what}:`"),
                    },
                )
            };
            Ok(DeclaredToken {
                owner: t.owner.ok_or_else(|| need("owner"))?,
                perms: Some(t.perms)
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| need("perms"))?,
                secret: t.secret.ok_or_else(|| need("secret"))?,
                name: t.name,
                paths: t.paths,
                text: None,
            })
        })
        .collect::<Result<Vec<_>, ConfigError>>()?;
    let mut cfg = finish(global, accounts, groups, vols, warnings)?;
    cfg.tokens = tokens;
    Ok(cfg)
}

fn section_header(ln: &str, loc: &Loc, vols: &mut Vec<RawVolume>) -> Result<Section, ConfigError> {
    let err = |kind| ConfigError::new(loc.clone(), kind);
    let inner = ln
        .strip_prefix('[')
        .and_then(|l| l.strip_suffix(']'))
        .ok_or_else(|| err(ErrorKind::BadSection(ln.into())))?;
    Ok(match inner {
        "global" => Section::Global,
        "accounts" => Section::Accounts,
        "groups" => Section::Groups,
        "tokens" => Section::Tokens(None),
        vp if vp.starts_with('/') => {
            if vp.contains("${") {
                return Err(err(ErrorKind::IdpVolume(ln.into())));
            }
            let vpath = VPath::parse(vp).map_err(|why| {
                err(ErrorKind::BadName {
                    name: vp.into(),
                    why,
                })
            })?;
            if vols.iter().any(|v| v.vpath == vpath) {
                return Err(err(ErrorKind::DuplicateVolume(vpath.to_string())));
            }
            vols.push(RawVolume {
                vpath,
                loc: loc.clone(),
                path: None,
                accs: Vec::new(),
                flags: Vec::new(),
            });
            Section::Volume(vols.len() - 1, VolPart::Path)
        }
        _ => return Err(err(ErrorKind::BadSection(ln.into()))),
    })
}

fn check_volume_complete(sec: &Section, vols: &[RawVolume]) -> Result<(), ConfigError> {
    if let Section::Volume(i, _) = sec {
        let v = &vols[*i];
        if v.path.is_none() {
            return Err(ConfigError::new(
                v.loc.clone(),
                ErrorKind::VolumeWithoutPath(v.vpath.to_string()),
            ));
        }
    }
    Ok(())
}

/// Resolve cross-references and compute effective volume flags.
fn finish(
    global: Global,
    accounts: Vec<Account>,
    groups: BTreeMap<GroupName, BTreeSet<UserName>>,
    raw: Vec<RawVolume>,
    warnings: Vec<Warning>,
) -> Result<Config, ConfigError> {
    let mut volumes = Vec::with_capacity(raw.len());
    for rv in raw {
        // a volume at or below the share prefix would be shadowed by (or shadow) shares
        if let Some(shr) = &global.shares
            && rv.vpath.strip_prefix(shr).is_some()
        {
            return Err(ConfigError::new(
                rv.loc.clone(),
                ErrorKind::VolumeAtSharePrefix(rv.vpath.to_string()),
            ));
        }
        let mut rules = Vec::with_capacity(rv.accs.len());
        for (loc, perms, who) in rv.accs {
            // A leading `-` subtracts: `r: *, -@acct` grants everyone but signed-in accounts.
            let (effect, name) = match who.strip_prefix('-').filter(|n| !n.is_empty()) {
                Some(n) => (Effect::Deny, n),
                None => (Effect::Allow, &who[..]),
            };
            let principal = principal(name, &loc, &global, &groups)?;
            rules.push(AccessRule {
                principal,
                perms,
                effect,
            });
        }
        let mut flags = VolFlags::default();
        for f in global.vol_defaults.iter().chain(&rv.flags) {
            flags.apply(f);
        }
        // a quota nobody can count would fail open
        if flags.limits.has_quota() && !flags.index {
            return Err(ConfigError::new(
                rv.loc.clone(),
                ErrorKind::QuotaWithoutIndex(rv.vpath.to_string()),
            ));
        }
        // a lifetime nobody can count would keep every upload forever
        if flags.lifetime.is_some() && !flags.index {
            return Err(ConfigError::new(
                rv.loc.clone(),
                ErrorKind::LifetimeWithoutIndex(rv.vpath.to_string()),
            ));
        }
        volumes.push(Volume {
            vpath: rv.vpath,
            path: rv.path.expect("checked by check_volume_complete"),
            rules,
            flags,
            loc: rv.loc,
        });
    }
    Ok(Config {
        global,
        accounts,
        groups,
        volumes,
        tokens: Vec::new(),
        warnings,
    })
}

fn principal(
    who: &str,
    loc: &Loc,
    global: &Global,
    groups: &BTreeMap<GroupName, BTreeSet<UserName>>,
) -> Result<Principal, ConfigError> {
    let err = |kind| ConfigError::new(loc.clone(), kind);
    if who.contains("${") {
        return Err(err(ErrorKind::IdpVolume(who.into())));
    }
    if who == "*" {
        return Ok(Principal::Everyone);
    }
    let Some(g) = who.strip_prefix('@') else {
        return Ok(Principal::User(user(who, loc)?));
    };
    if g == global.all_users_group {
        return Ok(Principal::AnyUser);
    }
    let g = GroupName::new(g).map_err(|why| {
        err(ErrorKind::BadName {
            name: g.into(),
            why,
        })
    })?;
    // With an IdP groups header, groups may exist only there; otherwise a typo would silently
    // grant nothing, so it is an error.
    if !groups.contains_key(&g) && global.idp.group_header.is_none() {
        return Err(err(ErrorKind::UndefinedGroup(g.to_string())));
    }
    Ok(Principal::Group(g))
}

fn user(s: &str, loc: &Loc) -> Result<UserName, ConfigError> {
    UserName::new(s).map_err(|why| {
        ConfigError::new(
            loc.clone(),
            ErrorKind::BadName {
                name: s.into(),
                why,
            },
        )
    })
}

/// `a, b, c: value` → `[(a, None), (b, None), (c, Some(value))]`. Everything after the first
/// colon is the value (values may contain commas and colons).
fn split_kv(ln: &str) -> Vec<(&str, Option<&str>)> {
    let mut out = Vec::new();
    let mut rest = ln.trim();
    while !rest.is_empty() {
        let comma = rest.find(',');
        let colon = rest.find(':');
        match (comma, colon) {
            (Some(c), Some(k)) if c < k => {
                out.push((rest[..c].trim(), None));
                rest = rest[c + 1..].trim();
            }
            (Some(c), None) => {
                out.push((rest[..c].trim(), None));
                rest = rest[c + 1..].trim();
            }
            (_, Some(k)) => {
                out.push((rest[..k].trim(), Some(rest[k + 1..].trim())));
                break;
            }
            (None, None) => {
                out.push((rest, None));
                break;
            }
        }
    }
    out.retain(|(k, _)| !k.is_empty());
    out
}

fn normalise_key(k: &str) -> String {
    k.replace('-', "_")
}

/// Volflags: one leading `-` negates; the rest is `snake_case`.
fn normalise_flag(k: &str) -> String {
    match k.strip_prefix('-') {
        Some(rest) => format!(
            "-{}",
            normalise_key(rest.trim_start_matches('-')).to_ascii_lowercase()
        ),
        None => normalise_key(k).to_ascii_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_kv_like_upstream() {
        assert_eq!(
            split_kv("a, b, c: 3"),
            vec![("a", None), ("b", None), ("c", Some("3"))]
        );
        assert_eq!(
            split_kv("q, lo: /x/%Y.log"),
            vec![("q", None), ("lo", Some("/x/%Y.log"))]
        );
        assert_eq!(
            split_kv("spinner: ,pad:0"),
            vec![("spinner", Some(",pad:0"))]
        );
        assert_eq!(split_kv("e2ds"), vec![("e2ds", None)]);
        assert_eq!(
            split_kv("no-robots, force-js"),
            vec![("no-robots", None), ("force-js", None)]
        );
    }

    #[test]
    fn flags_normalise() {
        assert_eq!(normalise_flag("follow-symlinks"), "follow_symlinks");
        assert_eq!(normalise_flag("--e2ds"), "-e2ds");
    }

    /// A volume quota is counted from the index: without `e2ds` it could never be enforced.
    #[test]
    fn quota_needs_the_index() {
        let cfg = |flags: &str| {
            crate::Config::from_str(
                "t.conf",
                &format!("[/]\n  /srv\n  accs:\n    rw: *\n  flags:\n    {flags}\n"),
            )
        };
        let e = cfg("vmaxb: 1g").unwrap_err();
        assert!(matches!(e.kind, ErrorKind::QuotaWithoutIndex(_)), "{e}");
        assert!(cfg("vmaxn: 100").is_err());
        let c = cfg("e2ds\n    vmaxb: 1g\n    maxn: 5,60").unwrap();
        let l = c.volumes[0].flags.limits;
        assert_eq!(l.vol_bytes, Some(1 << 30));
        assert_eq!(l.files_per_ip.map(|w| w.max), Some(5));
        // per-client limits and sz need no index
        assert!(cfg("maxb: 1g,300\n    sz: 1-1g").is_ok());
    }

    /// `lifetime` is counted from the upload times in the index.
    #[test]
    fn lifetime_needs_the_index() {
        let cfg = |flags: &str| {
            crate::Config::from_str(
                "t.conf",
                &format!("[/]\n  /srv\n  accs:\n    rw: *\n  flags:\n    {flags}\n"),
            )
        };
        let e = cfg("lifetime: 3600").unwrap_err();
        assert!(matches!(e.kind, ErrorKind::LifetimeWithoutIndex(_)), "{e}");
        let c = cfg("e2ds\n    lifetime: 3600").unwrap();
        assert_eq!(
            c.volumes[0].flags.lifetime,
            Some(std::time::Duration::from_secs(3600))
        );
        // 0 = off, as upstream
        assert_eq!(cfg("lifetime: 0").unwrap().volumes[0].flags.lifetime, None);
    }
}
