//! Opt-in upload limits ([`fp_vfs::UploadLimits`]): upstream's `Lim`, its refusing half
//! (`sz`, `maxn`, `maxb`, `vmaxb`, `vmaxn`).
//!
//! Every *new* file asks [`Limiter::admit`] once, before anything is written: an up2k
//! handshake that starts an upload or dedup-copies, and each whole-file write (PUT, multipart
//! part, text save, WebDAV PUT). A resumed upload (a repeated handshake, its chunk POSTs) is
//! never re-checked, so a limit lowered mid-upload does not strand it.
//!
//! Differences from upstream, on purpose:
//! - `maxb` counts the new file too: upstream refuses only once the window is already full,
//!   so a single 5 GiB upload passed `maxb: 1g,300`.
//! - A body of unknown size (multipart) is cut off at the first byte past a limit
//!   ([`Admission::check_len`]); upstream writes it whole, then deletes it.
//! - The per-IP windows survive config reloads (the limiter lives in [`crate::Up2k`]);
//!   upstream rebuilds its `Lim` objects, forgetting every client's history.
//! - `vmaxb`/`vmaxn` without the index are a config error, not silently unenforced.
//!
//! Like upstream, the quota is not exact under concurrency. A file is counted in the index
//! totals, in the upload registry, or as pending here; for the moment between an up2k upload
//! leaving the registry and its index row being written it is in none of them, so a handshake
//! landing exactly then sees one file less. Two bodies of unknown size streaming at once may
//! each use the whole remaining quota. Before the first scan has finished, the index totals
//! are low.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use fp_vfs::{UploadLimits, Volume};

use crate::{Result, Up2kError};

/// Clients tracked per volume before every client's expired history is swept (otherwise only
/// the uploading client's own is): bounds the map against many addresses (IPv6) uploading once.
const SWEEP_AT: usize = 4096;

/// Why an upload was refused. The texts are upstream's, verbatim (clients show them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    TooSmall,
    TooBig,
    /// `maxn` (429: the client may try again later).
    TooManyFiles,
    /// `maxb` (429).
    TooManyBytes,
    VolumeBytes,
    VolumeFiles,
    /// A quota is set but the index cannot be opened, so nothing can be counted: fail closed.
    NoIndex,
}

impl From<Refusal> for Up2kError {
    fn from(r: Refusal) -> Up2kError {
        let m = match r {
            Refusal::TooSmall => "file too small",
            Refusal::TooBig => "file too big",
            Refusal::TooManyFiles => return Up2kError::TooMany("too many uploads".into()),
            Refusal::TooManyBytes => {
                return Up2kError::TooMany("upload size limit exceeded".into());
            }
            Refusal::VolumeBytes => "volume has exceeded max size",
            Refusal::VolumeFiles => "volume has exceeded max num.files",
            Refusal::NoIndex => "the volume's upload quota cannot be checked (index unavailable)",
        };
        Up2kError::Invalid(m.into())
    }
}

/// Bytes and files, of a volume or of admitted files not counted elsewhere yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Usage {
    pub bytes: u64,
    pub files: u64,
}

impl std::ops::Add for Usage {
    type Output = Usage;
    fn add(self, o: Usage) -> Usage {
        Usage {
            bytes: self.bytes.saturating_add(o.bytes),
            files: self.files.saturating_add(o.files),
        }
    }
}

/// One new file in a client's history.
#[derive(Debug, Clone, Copy)]
struct Entry {
    at: Instant,
    bytes: u64,
}

/// One volume's state. Volumes over one root folder share it, as they share uploads.
#[derive(Default)]
struct VolState {
    /// Recent new files per client IP, oldest first.
    recent: HashMap<String, VecDeque<Entry>>,
    /// Admitted files that are neither in the index totals nor in the upload registry yet.
    pending: Usage,
}

impl VolState {
    /// Forget what no window can see any more: `ip`'s history always, everyone's when the map
    /// is large.
    fn prune(&mut self, ip: &str, now: Instant, lim: &UploadLimits) {
        let longest = [lim.files_per_ip, lim.bytes_per_ip]
            .iter()
            .flatten()
            .map(|w| w.span)
            .max();
        let Some(cutoff) = longest.and_then(|s| now.checked_sub(s)) else {
            return; // no window, or the process is younger than the window: all still counts
        };
        let expire = |q: &mut VecDeque<Entry>| {
            while q.front().is_some_and(|e| e.at < cutoff) {
                q.pop_front();
            }
        };
        if let Some(q) = self.recent.get_mut(ip) {
            expire(q);
        }
        if self.recent.len() >= SWEEP_AT {
            self.recent.retain(|_, q| {
                expire(q);
                !q.is_empty()
            });
        }
    }

    /// `ip`'s (files, bytes) within the last `span`.
    fn within(&self, ip: &str, now: Instant, span: std::time::Duration) -> (u64, u64) {
        let Some(q) = self.recent.get(ip) else {
            return (0, 0);
        };
        let cutoff = now.checked_sub(span);
        q.iter()
            .rev()
            .take_while(|e| cutoff.is_none_or(|c| e.at >= c))
            .fold((0, 0), |(n, b), e| (n + 1, b.saturating_add(e.bytes)))
    }
}

/// The most bytes an admitted file may have, and the refusal when it has more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Cap {
    pub bytes: u64,
    pub why: Refusal,
}

impl Cap {
    /// Keep the tighter of two caps.
    fn tighten(cap: &mut Option<Cap>, bytes: u64, why: Refusal) {
        if cap.is_none_or(|c| bytes < c.bytes) {
            *cap = Some(Cap { bytes, why });
        }
    }
}

/// The per-volume limiter, one per server (in [`crate::Up2k`]).
#[derive(Default)]
pub(crate) struct Limiter {
    vols: Mutex<HashMap<PathBuf, Arc<Mutex<VolState>>>>,
}

impl Limiter {
    fn state(&self, vol: &Volume) -> Arc<Mutex<VolState>> {
        self.vols
            .lock()
            .unwrap()
            .entry(vol.root.clone())
            .or_default()
            .clone()
    }

    /// Admit one new file of `size` bytes (`None`: not known yet, then the returned cap is
    /// enforced while it streams) for client `ip`, or refuse it.
    ///
    /// `used` reads what the volume holds (index totals plus unfinished uploads); it is called
    /// only when a quota is set, under the volume's lock, so concurrent admissions to one
    /// volume see each other's pending files. Lock order: volume state, then whatever `used`
    /// takes (index, registry); nothing takes the volume state while holding those.
    pub(crate) fn admit(
        &self,
        vol: &Volume,
        ip: &str,
        size: Option<u64>,
        used: impl FnOnce() -> Result<Usage>,
    ) -> Result<Admission> {
        let lim = vol.flags.limits;
        if lim.is_off() {
            return Ok(Admission::free());
        }
        let mut cap = None;
        if let Some(r) = lim.size {
            if size.is_some_and(|s| s < r.min) {
                return Err(Refusal::TooSmall.into());
            }
            if let Some(max) = r.max {
                Cap::tighten(&mut cap, max, Refusal::TooBig);
            }
        }

        let state = self.state(vol);
        let mut st = state.lock().unwrap();
        let now = Instant::now();
        st.prune(ip, now, &lim);
        if let Some(w) = lim.files_per_ip
            && st.within(ip, now, w.span).0 >= w.max
        {
            return Err(Refusal::TooManyFiles.into());
        }
        if let Some(w) = lim.bytes_per_ip {
            let recent = st.within(ip, now, w.span).1;
            if recent >= w.max {
                return Err(Refusal::TooManyBytes.into());
            }
            Cap::tighten(&mut cap, w.max - recent, Refusal::TooManyBytes);
        }
        if lim.has_quota() {
            let u = used()? + st.pending;
            if let Some(max) = lim.vol_bytes {
                if u.bytes > max {
                    return Err(Refusal::VolumeBytes.into());
                }
                Cap::tighten(&mut cap, max - u.bytes, Refusal::VolumeBytes);
            }
            if lim.vol_files.is_some_and(|max| u.files >= max) {
                return Err(Refusal::VolumeFiles.into());
            }
        }
        if let (Some(s), Some(c)) = (size, cap)
            && s > c.bytes
        {
            return Err(c.why.into());
        }

        // admitted: it counts against the client's windows (attempts count, as upstream's
        // up2k does) and, until it is counted elsewhere, against the quota
        let known = size.unwrap_or(0);
        if lim.files_per_ip.is_some() || lim.bytes_per_ip.is_some() {
            st.recent
                .entry(ip.to_owned())
                .or_default()
                .push_back(Entry {
                    at: now,
                    bytes: known,
                });
        }
        let held = Usage {
            bytes: known,
            files: 1,
        };
        if lim.has_quota() {
            st.pending = st.pending + held;
        }
        drop(st);
        Ok(Admission {
            inner: Some(Held {
                state,
                ip: ip.to_owned(),
                at: now,
                held: if lim.has_quota() {
                    held
                } else {
                    Usage::default()
                },
                limits: lim,
                sized: size.is_some(),
            }),
            cap,
        })
    }
}

/// The admitted file's ties to its volume's state.
struct Held {
    state: Arc<Mutex<VolState>>,
    ip: String,
    /// When it was admitted (its entry in the client's history).
    at: Instant,
    /// What it adds to the volume's pending usage (zero without a quota).
    held: Usage,
    limits: UploadLimits,
    /// The size was known at admission (else its bytes are added by [`Admission::complete`]).
    sized: bool,
}

/// A file admitted by its volume's limits. It holds the file's share of the volume quota:
/// drop it only once the file is in the index or the upload registry, where it is counted
/// next (dropping early lets a concurrent upload take the same room). Never drop it while
/// holding the registry or index lock (see [`Limiter::admit`] for the order).
#[must_use = "the admission holds the file's quota share until dropped"]
pub(crate) struct Admission {
    inner: Option<Held>,
    /// The most bytes the file may have; `None` = no limit applies.
    pub cap: Option<Cap>,
}

impl Admission {
    /// No limits on this volume.
    fn free() -> Admission {
        Admission {
            inner: None,
            cap: None,
        }
    }

    /// A body of unknown size has `n` bytes so far: refuse it once that is too many.
    pub(crate) fn check_len(&self, n: u64) -> Result<()> {
        match self.cap {
            Some(c) if n > c.bytes => Err(c.why.into()),
            _ => Ok(()),
        }
    }

    /// The file is fully written with `n` bytes, about to be put in place. A body whose size
    /// was unknown is checked against the minimum now, and its bytes start to count.
    pub(crate) fn complete(&mut self, n: u64) -> Result<()> {
        self.check_len(n)?;
        let Some(h) = &mut self.inner else {
            return Ok(());
        };
        if h.limits.size.is_some_and(|r| n < r.min) {
            return Err(Refusal::TooSmall.into());
        }
        if h.sized {
            return Ok(());
        }
        let mut st = h.state.lock().unwrap();
        if let Some(e) = st
            .recent
            .get_mut(&h.ip)
            .and_then(|q| q.iter_mut().rev().find(|e| e.at == h.at))
        {
            e.bytes = n;
        }
        if h.limits.has_quota() {
            st.pending.bytes = st.pending.bytes.saturating_add(n);
            h.held.bytes = n;
        }
        h.sized = true;
        Ok(())
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        if let Some(h) = &self.inner
            && h.held != Usage::default()
        {
            let mut st = h.state.lock().unwrap();
            st.pending.bytes = st.pending.bytes.saturating_sub(h.held.bytes);
            st.pending.files = st.pending.files.saturating_sub(h.held.files);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_vfs::{SizeRange, VPath, VolFlags, Window};
    use std::time::Duration;

    fn vol(limits: UploadLimits) -> Volume {
        Volume {
            vpath: VPath::parse("lim").unwrap(),
            root: "/srv/limits-test".into(),
            rules: Vec::new(),
            flags: VolFlags {
                limits,
                ..Default::default()
            },
            hist: "/srv/limits-test/.hist".into(),
            state_rels: Vec::new(),
        }
    }

    fn none() -> Result<Usage> {
        panic!("no quota is set, the usage must not be read")
    }

    #[test]
    fn off_admits_everything_without_reading_usage() {
        let l = Limiter::default();
        let a = l.admit(
            &vol(UploadLimits::default()),
            "1.2.3.4",
            Some(u64::MAX),
            none,
        );
        assert!(a.unwrap().cap.is_none());
    }

    #[test]
    fn size_range() {
        let l = Limiter::default();
        let v = vol(UploadLimits {
            size: Some(SizeRange {
                min: 10,
                max: Some(100),
            }),
            ..Default::default()
        });
        let err = |s| {
            l.admit(&v, "ip", Some(s), none)
                .err()
                .map(|e| e.to_string())
        };
        assert_eq!(err(9).as_deref(), Some("file too small"));
        assert_eq!(err(101).as_deref(), Some("file too big"));
        assert_eq!(err(10), None);
        assert_eq!(err(100), None);
        // unknown size: the cap stops it streaming, the minimum is checked at the end
        let mut a = l.admit(&v, "ip", None, none).unwrap();
        assert!(a.check_len(100).is_ok());
        assert_eq!(a.check_len(101).unwrap_err().to_string(), "file too big");
        assert_eq!(a.complete(5).unwrap_err().to_string(), "file too small");
        assert!(a.complete(50).is_ok());
    }

    #[test]
    fn per_ip_windows() {
        let l = Limiter::default();
        let v = vol(UploadLimits {
            files_per_ip: Some(Window {
                max: 3,
                span: Duration::from_secs(600),
            }),
            bytes_per_ip: Some(Window {
                max: 1000,
                span: Duration::from_secs(600),
            }),
            ..Default::default()
        });
        let admit = |ip, s| {
            l.admit(&v, ip, s, none)
                .map(drop)
                .map_err(|e| e.to_string())
        };
        // the new file counts: one file above the window is refused outright (upstream: passed)
        assert_eq!(
            admit("a", Some(1001)).unwrap_err(),
            "upload size limit exceeded"
        );
        assert!(admit("a", Some(600)).is_ok());
        assert_eq!(
            admit("a", Some(401)).unwrap_err(),
            "upload size limit exceeded"
        );
        assert!(admit("a", Some(400)).is_ok());
        // the byte window is full now, even for an empty file
        assert_eq!(
            admit("a", Some(0)).unwrap_err(),
            "upload size limit exceeded"
        );
        // other clients are not affected; the count window
        assert!(admit("b", Some(1)).is_ok());
        assert!(admit("b", None).is_ok());
        assert!(admit("b", Some(1)).is_ok());
        assert_eq!(admit("b", Some(1)).unwrap_err(), "too many uploads");
        assert!(matches!(
            l.admit(&v, "b", Some(1), none).err(),
            Some(Up2kError::TooMany(_))
        ));
    }

    #[test]
    fn unknown_size_bytes_count_once_written() {
        let l = Limiter::default();
        let v = vol(UploadLimits {
            bytes_per_ip: Some(Window {
                max: 1000,
                span: Duration::from_secs(600),
            }),
            ..Default::default()
        });
        let mut a = l.admit(&v, "a", None, none).unwrap();
        assert_eq!(a.cap.map(|c| c.bytes), Some(1000));
        a.complete(900).unwrap();
        drop(a);
        let a = l.admit(&v, "a", None, none).unwrap();
        assert_eq!(a.cap.map(|c| c.bytes), Some(100));
    }

    #[test]
    fn volume_quota_counts_pending_admissions() {
        let l = Limiter::default();
        let v = vol(UploadLimits {
            vol_bytes: Some(1000),
            vol_files: Some(4),
            ..Default::default()
        });
        let on_disk = || {
            Ok(Usage {
                bytes: 500,
                files: 2,
            })
        };
        let err = |a: Result<Admission>| a.err().map(|e| e.to_string());
        assert_eq!(
            err(l.admit(&v, "a", Some(501), on_disk)).as_deref(),
            Some("volume has exceeded max size")
        );
        // held admissions count until dropped
        let first = l.admit(&v, "a", Some(300), on_disk).unwrap();
        assert_eq!(
            err(l.admit(&v, "b", Some(201), on_disk)).as_deref(),
            Some("volume has exceeded max size")
        );
        let second = l.admit(&v, "b", Some(200), on_disk).unwrap();
        assert_eq!(
            err(l.admit(&v, "c", Some(0), on_disk)).as_deref(),
            Some("volume has exceeded max num.files")
        );
        drop((first, second));
        assert!(l.admit(&v, "c", Some(500), on_disk).is_ok());
        // an unreadable index refuses (fail closed)
        let broken = || Err(Refusal::NoIndex.into());
        assert!(l.admit(&v, "c", Some(1), broken).is_err());
    }
}
