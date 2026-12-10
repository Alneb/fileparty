//! The log file: one writer thread fed by a bounded channel, so a slow disk never stalls a
//! request (lines beyond the channel are counted and reported as lost, not waited for).
//!
//! The file name is the `lo` pattern formatted with the time of each line (strftime), checked
//! once per second: when it changes the old file is closed, the new one opened, and with
//! `lo-keep` the finished files are tidied ([`crate::keep`]). Every open writes a header line
//! naming the program, the time zone, and whether the times are local or UTC, so a file read
//! on its own (or after a restart in the middle of it) says what its timestamps mean.
//! `reopen` (SIGHUP) closes and reopens the same name, for logrotate's move-then-signal.

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender};
use std::time::{Duration, Instant, SystemTime};

use jiff::Zoned;

pub(crate) enum Msg {
    Line { at: Zoned, text: String },
    Reopen,
    Flush(SyncSender<()>),
}

pub(crate) struct Writer {
    pub pattern: String,
    pub keep: Option<Duration>,
    pub utc: bool,
    cur: Option<(PathBuf, BufWriter<File>)>,
    /// The name for the second last asked about (formatting the pattern per line is waste).
    named: Option<(i64, PathBuf)>,
    /// Open failures are reported once a minute, not per line.
    complained: Option<Instant>,
    dropped: u64,
}

impl Writer {
    pub fn new(pattern: String, keep: Option<Duration>, utc: bool) -> Writer {
        Writer {
            pattern,
            keep,
            utc,
            cur: None,
            named: None,
            complained: None,
            dropped: 0,
        }
    }

    pub fn run(mut self, rx: Receiver<Msg>) {
        while let Ok(m) = rx.recv() {
            self.handle(m);
            while let Ok(m) = rx.try_recv() {
                self.handle(m);
            }
            self.flush();
        }
        self.flush();
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Line { at, text } => self.line(&at, &text),
            Msg::Reopen => {
                self.flush();
                self.cur = None;
            }
            Msg::Flush(ack) => {
                self.flush();
                let _ = ack.send(());
            }
        }
    }

    fn flush(&mut self) {
        if let Some((_, w)) = &mut self.cur {
            let _ = w.flush();
        }
    }

    fn name_for(&mut self, at: &Zoned) -> PathBuf {
        let sec = at.timestamp().as_second();
        match &self.named {
            Some((s, p)) if *s == sec => p.clone(),
            _ => {
                let p = PathBuf::from(
                    jiff::fmt::strtime::format(&self.pattern, at)
                        .unwrap_or_else(|_| self.pattern.clone()),
                );
                self.named = Some((sec, p.clone()));
                p
            }
        }
    }

    fn line(&mut self, at: &Zoned, text: &str) {
        let want = self.name_for(at);
        if self.cur.as_ref().is_none_or(|(p, _)| *p != want) {
            self.flush();
            self.cur = None;
            match open(&want, at, self.utc) {
                Ok(w) => {
                    self.cur = Some((want.clone(), w));
                    self.complained = None;
                    if let Some(keep) = self.keep {
                        tidy_later(self.pattern.clone(), want, keep);
                    }
                }
                Err(e) => {
                    self.dropped += 1;
                    if self
                        .complained
                        .is_none_or(|t| t.elapsed() > Duration::from_secs(60))
                    {
                        self.complained = Some(Instant::now());
                        eprintln!(
                            "fileparty: cannot write the log file {}: {e} (lines are lost until it works)",
                            want.display()
                        );
                    }
                    return;
                }
            }
        }
        let Some((_, w)) = &mut self.cur else { return };
        if self.dropped > 0 {
            let _ = writeln!(
                w,
                "# {} lines are missing here: the log file could not be written",
                self.dropped
            );
            self.dropped = 0;
        }
        if w.write_all(text.as_bytes()).is_err() {
            self.cur = None;
            self.dropped += 1;
        }
    }
}

fn open(path: &PathBuf, at: &Zoned, utc: bool) -> io::Result<BufWriter<File>> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let f = File::options().create(true).append(true).open(path)?;
    let mut w = BufWriter::with_capacity(64 << 10, f);
    let zone = at
        .time_zone()
        .iana_name()
        .unwrap_or("local time")
        .to_owned();
    writeln!(
        w,
        "# fileparty {}: log opened {}; times in this file are {}",
        crate::version(),
        at.strftime("%Y-%m-%d %H:%M:%S"),
        if utc {
            "UTC".to_owned()
        } else {
            format!("{zone} (UTC{})", at.strftime("%:z"))
        }
    )?;
    Ok(w)
}

/// Tidy on its own thread: gzipping a big file must not hold up the log.
fn tidy_later(pattern: String, current: PathBuf, keep: Duration) {
    let _ = std::thread::Builder::new()
        .name("log-tidy".into())
        .spawn(move || {
            let t = crate::keep::tidy(&pattern, &current, keep, SystemTime::now());
            for p in &t.compressed {
                tracing::info!("log: compressed the finished log {}", p.display());
            }
            for p in &t.deleted {
                tracing::info!("log: deleted {} (older than lo-keep)", p.display());
            }
            for (p, e) in &t.failed {
                tracing::warn!("log: could not tidy {}: {e}", p.display());
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> Zoned {
        s.parse().unwrap()
    }

    #[test]
    fn rolls_by_the_pattern_and_reopens() {
        let d = tempfile::tempdir().unwrap();
        let pat = d.path().join("sub/fp-%Y%m%d.log");
        let mut w = Writer::new(pat.to_str().unwrap().to_owned(), None, false);
        w.line(&at("2026-11-21T23:59:59+01:00[Europe/Berlin]"), "one\n");
        w.line(&at("2026-11-21T23:59:59.5+01:00[Europe/Berlin]"), "two\n");
        w.line(&at("2026-11-22T00:00:01+01:00[Europe/Berlin]"), "three\n");
        w.handle(Msg::Reopen);
        w.line(&at("2026-11-22T00:00:02+01:00[Europe/Berlin]"), "four\n");
        w.flush();
        let a = fs::read_to_string(d.path().join("sub/fp-20261121.log")).unwrap();
        let b = fs::read_to_string(d.path().join("sub/fp-20261122.log")).unwrap();
        let body = |s: &str| {
            s.lines()
                .filter(|l| !l.starts_with('#'))
                .collect::<Vec<_>>()
                .join(",")
        };
        assert_eq!(body(&a), "one,two");
        assert_eq!(body(&b), "three,four");
        assert!(
            a.starts_with("# fileparty ")
                && a.contains("times in this file are Europe/Berlin (UTC+01:00)"),
            "{a}"
        );
        assert_eq!(b.matches("log opened").count(), 2, "a reopen marks itself");
    }
}
