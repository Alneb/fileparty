//! `lo-keep`: finished log files (an `lo` pattern with a date in its name starts a new file
//! when the date changes) are gzipped, and deleted once older than N days.
//!
//! Which files are ours is decided by shape: a file in the pattern's folder whose name matches
//! the pattern's file name with every `%x` as a wildcard (plus an optional `.gz`). The file
//! being written is never touched. A folder part with `%` in it is not tidied (we could not
//! tell which folders are ours).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// What a tidy pass did, for the log.
#[derive(Debug, Default, PartialEq)]
pub struct Tidied {
    pub compressed: Vec<PathBuf>,
    pub deleted: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, String)>,
}

/// The pattern's file name as literal pieces between wildcards.
fn pieces(name: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = name;
    while let Some(i) = rest.find('%') {
        out.push(&rest[..i]);
        // `%x`, `%-d`, `%_H`, `%3f`…: skip flags/width up to the conversion letter
        let tail = &rest[i + 1..];
        let end = tail
            .char_indices()
            .find(|(_, c)| c.is_ascii_alphabetic() || *c == '%')
            .map_or(tail.len(), |(j, c)| j + c.len_utf8());
        rest = &tail[end..];
    }
    out.push(rest);
    out
}

/// Does `name` match the pieces (each gap one or more characters)?
fn matches(pieces: &[&str], name: &str) -> bool {
    let Some((first, rest)) = pieces.split_first() else {
        return false;
    };
    let Some(mut s) = name.strip_prefix(first) else {
        return false;
    };
    for (i, p) in rest.iter().enumerate() {
        let last = i == rest.len() - 1;
        if last {
            return s.len() > p.len() && s.ends_with(p);
        }
        // the gap is at least one character, then the next literal
        let Some(at) = s.get(1..).and_then(|t| t.find(p)) else {
            return false;
        };
        s = &s[1 + at + p.len()..];
    }
    s.is_empty()
}

/// Gzip the finished files of `pattern` and delete those older than `keep`. `current` is the
/// file being written.
pub fn tidy(pattern: &str, current: &Path, keep: Duration, now: SystemTime) -> Tidied {
    let mut done = Tidied::default();
    let p = Path::new(pattern);
    let (Some(dir), Some(name)) = (p.parent(), p.file_name().and_then(|n| n.to_str())) else {
        return done;
    };
    if dir.to_string_lossy().contains('%') || !name.contains('%') {
        return done;
    }
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let pcs = pieces(name);
    let Ok(rd) = fs::read_dir(dir) else {
        return done;
    };
    for e in rd.flatten() {
        let path = e.path();
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let plain = fname.strip_suffix(".gz").unwrap_or(fname);
        if !matches(&pcs, plain) || same_file(&path, current) {
            continue;
        }
        let Ok(meta) = e.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .unwrap_or_default();
        let r = if age > keep {
            fs::remove_file(&path).map(|()| done.deleted.push(path.clone()))
        } else if !fname.ends_with(".gz") {
            gzip(&path, &meta).map(|()| done.compressed.push(path.clone()))
        } else {
            Ok(())
        };
        if let Err(e) = r {
            done.failed.push((path, e.to_string()));
        }
    }
    done
}

fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => a == b,
    }
}

/// `x.log` → `x.log.gz` with the original's modification time (so its age still counts from
/// its last line), written beside it first and renamed into place.
fn gzip(path: &Path, meta: &fs::Metadata) -> io::Result<()> {
    // Two tidies of the same log (two SIGHUPs, or SIGHUP during a date rotation) shared
    // `<gz>.tmp` and raced on rename/remove. Tidying is rare; one at a time is enough.
    static TIDY: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _serial = TIDY.lock().unwrap_or_else(|p| p.into_inner());
    let mut gz_name = path.as_os_str().to_owned();
    gz_name.push(".gz");
    let gz = PathBuf::from(gz_name);
    let mut tmp_name = gz.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);
    let r = (|| {
        let mut src = fs::File::open(path)?;
        let out = fs::File::create(&tmp)?;
        let mut enc = flate2::write::GzEncoder::new(out, flate2::Compression::default());
        io::copy(&mut src, &mut enc)?;
        let out = enc.finish()?;
        out.sync_all()?;
        if let Ok(m) = meta.modified() {
            out.set_modified(m)?;
        }
        fs::rename(&tmp, &gz)?;
        fs::remove_file(path)
    })();
    if r.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn pattern_shapes() {
        let p = pieces("fp-%Y-%m%d.log");
        assert_eq!(
            p,
            ["fp-", "-", "", ".log"],
            "%m%d: two fields, an empty piece between"
        );
        assert!(matches(&p, "fp-2026-1121.log"));
        assert!(!matches(&p, "fp-2026-1121.txt"));
        assert!(!matches(&p, "other-2026-1121.log"));
        assert!(
            !matches(&p, "fp--.log"),
            "each field is at least one character"
        );
        let p = pieces("%Y%m%d");
        assert!(matches(&p, "20261121"));
        assert_eq!(pieces("a-%-d.log"), ["a-", ".log"]);
    }

    #[test]
    fn compresses_and_expires() {
        let d = tempfile::tempdir().unwrap();
        let pat = d.path().join("fp-%Y%m%d.log");
        let pat = pat.to_str().unwrap();
        let w = |n: &str, age_days: u64| {
            let p = d.path().join(n);
            fs::write(&p, format!("lines of {n}\n")).unwrap();
            let t = SystemTime::now() - Duration::from_secs(age_days * 86400);
            fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(t)
                .unwrap();
            p
        };
        let old = w("fp-20261101.log", 20);
        let recent = w("fp-20261120.log", 1);
        let current = w("fp-20261121.log", 0);
        let unrelated = w("notes.txt", 30);
        let t = tidy(
            pat,
            &current,
            Duration::from_secs(7 * 86400),
            SystemTime::now(),
        );
        assert_eq!(t.deleted, [old]);
        assert_eq!(t.compressed, [recent.as_path()]);
        assert!(t.failed.is_empty());
        assert!(current.exists() && unrelated.exists() && !recent.exists());
        let gz = d.path().join("fp-20261120.log.gz");
        let mut s = String::new();
        flate2::read::GzDecoder::new(fs::File::open(&gz).unwrap())
            .read_to_string(&mut s)
            .unwrap();
        assert_eq!(s, "lines of fp-20261120.log\n");
        let age = SystemTime::now()
            .duration_since(fs::metadata(&gz).unwrap().modified().unwrap())
            .unwrap();
        assert!(
            age > Duration::from_secs(86000),
            "keeps the original's time"
        );
        // a second pass changes nothing; the .gz expires like the plain file would
        let again = tidy(
            pat,
            &current,
            Duration::from_secs(7 * 86400),
            SystemTime::now(),
        );
        assert_eq!(again, Tidied::default());
        let t = tidy(pat, &current, Duration::from_secs(3600), SystemTime::now());
        assert_eq!(t.deleted, [gz]);
    }
}
