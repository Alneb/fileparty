//! Upload names: validating the client's name, claiming a free one, the `.PARTIAL` file, and
//! the free-space check.

use std::io;

use crate::hash::Sha512;
use cap_std::fs::{Dir, OpenOptions};
use fp_vfs::Resolved;

use crate::{Replace, Result, Up2kError, Uploader, join};

/// Linux NAME_MAX, in bytes.
const NAME_MAX: usize = 255;
/// Room kept for the `-<time>-<tag>` and `.PARTIAL` suffixes.
const SUFFIX_ROOM: usize = 40;

/// The client's file name, or why not. upstream sanitises silently (NUL → `_`, keeps the last
/// `/` segment); a name the server would have to alter is refused instead, so the file never
/// lands under a name the client did not choose.
pub fn check_name(name: &str) -> Result<String> {
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.chars().any(char::is_control);
    if bad {
        return Err(Up2kError::invalid("filename contains '/' or is invalid"));
    }
    if name.len() > NAME_MAX - SUFFIX_ROOM {
        return Err(Up2kError::invalid(format!(
            "filename is longer than {} bytes",
            NAME_MAX - SUFFIX_ROOM
        )));
    }
    Ok(name.to_owned())
}

/// Refuse an upload that would leave less than the volume's `df` free.
pub fn check_space(folder: &Resolved, size: u64) -> Result<()> {
    let Some(min) = folder.vol.flags.min_free else {
        return Ok(());
    };
    let dir = folder.open_dir()?;
    let st = rustix::fs::fstatvfs(&dir).map_err(io::Error::from)?;
    let free = st.f_bavail.saturating_mul(st.f_frsize);
    if free.saturating_sub(size) < min {
        return Err(Up2kError::Full(format!(
            "server HDD is full; {} GiB free, {} GiB needed",
            free >> 30,
            (size + min) >> 30
        )));
    }
    Ok(())
}

/// `name` split for suffixing: `a.tar.gz` → (`a`, `.tar.gz`); extensions are short.
fn split_ext(name: &str) -> (&str, &str) {
    let mut cut = name.len();
    let mut rest = name;
    while let Some(i) = rest.rfind('.') {
        if i == 0 || rest.len() - i > 8 {
            break;
        }
        cut = i;
        rest = &name[..i];
        if !(rest.ends_with(".tar") || rest.ends_with(".TAR")) {
            break;
        }
    }
    name.split_at(cut)
}

/// A short tag from the uploader's IP (salted, so the IP is not readable from the name):
/// upstream names a duplicate upload `<name>-<time>-<iphash>` the same way.
fn ip_tag(ip: &str) -> String {
    let d = Sha512::digest(format!("{}\n{ip}", crate::proto::WARK_SALT));
    d[..3].iter().map(|b| format!("{b:02x}")).collect()
}

/// The final name of an upload, from [`claim`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub name: String,
    /// `name` is an existing file the upload replaces: it stays untouched until the finished
    /// `.PARTIAL` is renamed over it (one `rename`: readers see the old or the new file, and a
    /// failed upload leaves the old one). `false`: `name` is our empty placeholder.
    pub replaces: bool,
}

/// Reserve the final name in `dir`. A new name is reserved by creating it empty (so concurrent
/// uploads of other files cannot take it). An existing file is replaced if `replace` says so
/// and the uploader may delete — it is *not* removed here (upstream deletes it first, so a
/// failed upload lost the file); otherwise the upload gets `<stem>-<time>-<tag><ext>`.
#[allow(clippy::too_many_arguments)]
pub fn claim(
    dir: &Dir,
    folder: &Resolved,
    name: &str,
    replace: Replace,
    lmod: i64,
    t0: i64,
    who: &Uploader,
) -> Result<Claim> {
    let replace = match replace {
        Replace::Skip => Replace::Skip,
        _ if !who.may_delete => Replace::No,
        r => r,
    };
    // `rand`: the uploader's name is replaced by a random one (its extension kept), and a random
    // name never replaces anything
    let naming = folder.vol.flags.naming;
    let random;
    let (name, replace) = if naming.random {
        random = random_name(name, naming.random_len);
        (random.as_str(), Replace::No)
    } else {
        (name, replace)
    };
    if let Ok(m) = dir.symlink_metadata(name) {
        let overwrite = match replace {
            Replace::Skip => {
                return Err(Up2kError::Conflict(
                    "upload rejected, a file with that name already exists".into(),
                ));
            }
            Replace::No => false,
            Replace::Always => true,
            Replace::IfNewer => m
                .modified()
                .ok()
                .and_then(|t| t.into_std().duration_since(std::time::UNIX_EPOCH).ok())
                .is_none_or(|t| (t.as_secs() as i64) <= lmod),
        };
        if overwrite && m.is_file() {
            tracing::info!(
                "replacing existing file at {}",
                join(folder.rem.as_str(), name)
            );
            // the index row is replaced when the new file is recorded
            return Ok(Claim {
                name: name.to_owned(),
                replaces: true,
            });
        }
    }
    let (stem, ext) = split_ext(name);
    let tag = ip_tag(&who.ip);
    for n in 0..100u32 {
        let cand = match n {
            0 => name.to_owned(),
            1 => format!("{stem}-{t0}-{tag}{ext}"),
            n => format!("{stem}-{t0}-{tag}-{n}{ext}"),
        };
        match dir.open_with(&cand, OpenOptions::new().write(true).create_new(true)) {
            Ok(_) => {
                return Ok(Claim {
                    name: cand,
                    replaces: false,
                });
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(Up2kError::Later(
        "could not find a free filename; please try again later".into(),
    ))
}

/// `rand`: `len` random characters (letters and digits) plus `name`'s extension.
fn random_name(name: &str, len: u8) -> String {
    use rand::Rng as _;
    let (_, ext) = split_ext(name);
    let mut r = rand::rng();
    let stem: String = (0..len)
        .map(|_| r.sample(rand::distr::Alphanumeric) as char)
        .collect();
    format!("{stem}{ext}")
}

/// Create the `.PARTIAL` for `name`, sized to the upload (sparse: chunks land in any order).
/// It becomes the final file by a rename (same inode), so this is where `chmod_f` / `uid` /
/// `gid` are applied — once, for every way of uploading.
pub fn create_partial(dir: &Dir, folder: &Resolved, name: &str, size: u64) -> Result<String> {
    for n in 0..100u32 {
        let tnam = match n {
            0 => format!("{name}.PARTIAL"),
            n => format!("{name}.{n}.PARTIAL"),
        };
        match dir.open_with(&tnam, OpenOptions::new().write(true).create_new(true)) {
            Ok(f) => {
                f.set_len(size)?;
                let nf = folder.vol.flags.new_files;
                if let Err(e) = fp_vfs::set_new_owner(&f, nf.file_mode, nf) {
                    let _ = dir.remove_file(&tnam);
                    return Err(e.into());
                }
                return Ok(tnam);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(Up2kError::Later(
        "could not create a partial file; please try again later".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ext_split() {
        assert_eq!(split_ext("a.txt"), ("a", ".txt"));
        assert_eq!(split_ext("a.tar.gz"), ("a", ".tar.gz"));
        assert_eq!(split_ext("noext"), ("noext", ""));
        assert_eq!(split_ext(".bashrc"), (".bashrc", ""));
        assert_eq!(split_ext("x.verylongext"), ("x.verylongext", ""));
        assert!(check_name("a/b").is_err() && check_name("..").is_err());
        assert!(check_name("a\nb").is_err() && check_name(".ok").is_ok());
    }
}
