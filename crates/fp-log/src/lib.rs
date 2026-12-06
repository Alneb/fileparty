//! The server's log: the terminal (stderr) and, with `lo`, a file. Design: docs/LOGGING.md.
//!
//! One line per event, readable without tools:
//!
//! ```text
//! 2026-11-21 12:48:44.123  info   access  alice@192.168.1.5  GET /music/a.flac  200 OK, sent 4.2 MiB in 1.3 s (3.2 MiB/s)
//! 2026-11-21 12:48:45.002  WARN   auth    wrong password  (client_ip: 10.0.0.7)
//! ```
//!
//! The file gets the full date on every line and never colours; the terminal gets the time and
//! colours when it is a terminal (`ansi` / `no-ansi` / `NO_COLOR` decide otherwise). The
//! category is the part of the server that speaks (taken from the crate: `fp_db` → index).
//! Lines from before the config is read are kept and written to the file once it is known.

mod file;
pub mod human;
pub mod keep;

use std::fmt::Write as _;
use std::io::{IsTerminal, Write as _};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::Zoned;
use jiff::tz::TimeZone;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;

/// Terminal colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Color {
    /// When stderr is a terminal and `NO_COLOR` is unset.
    #[default]
    Auto,
    Always,
    Never,
}

/// What the config says about the log.
#[derive(Debug, Clone, Default)]
pub struct Opts {
    /// `lo`: the file's path, strftime-formatted per line (`log/fileparty-%Y-%m%d.log`).
    pub file: Option<String>,
    /// `q`: the terminal shows warnings and errors only (the file still gets everything).
    pub quiet: bool,
    pub color: Color,
    /// `log-utc`: UTC times instead of the local zone.
    pub utc: bool,
    /// `lo-keep`: gzip finished files, delete them after this long.
    pub keep: Option<Duration>,
}

/// Lines the file channel holds before new ones are counted as lost.
const QUEUE: usize = 16 << 10;
/// Lines kept from before the config is read.
const EARLY: usize = 10_000;

enum Sink {
    /// Not configured yet: lines wait here.
    Early(Vec<(Zoned, String)>),
    Off,
    On(SyncSender<file::Msg>),
}

struct Shared {
    quiet: AtomicBool,
    color: AtomicBool,
    utc: AtomicBool,
    sink: Mutex<Sink>,
    /// Lines the file channel had no room for since the last note about it.
    lost: AtomicU64,
}

impl Shared {
    fn now(&self) -> Zoned {
        if self.utc.load(Ordering::Relaxed) {
            jiff::Timestamp::now().to_zoned(TimeZone::UTC)
        } else {
            Zoned::now()
        }
    }

    fn to_file(&self, at: Zoned, text: String) {
        let mut sink = self.sink.lock().unwrap_or_else(|p| p.into_inner());
        match &mut *sink {
            Sink::Early(v) if v.len() < EARLY => v.push((at, text)),
            Sink::Early(_) | Sink::Off => {}
            Sink::On(tx) => match tx.try_send(file::Msg::Line {
                at: at.clone(),
                text,
            }) {
                Ok(()) => {
                    let lost = self.lost.swap(0, Ordering::Relaxed);
                    if lost > 0 {
                        let text = format!(
                            "{}  WARN   log       {lost} lines were not written: the log file could not keep up\n",
                            stamp(&at)
                        );
                        let _ = tx.try_send(file::Msg::Line { at, text });
                    }
                }
                Err(TrySendError::Full(_)) => {
                    self.lost.fetch_add(1, Ordering::Relaxed);
                }
                Err(TrySendError::Disconnected(_)) => *sink = Sink::Off,
            },
        }
    }
}

/// The installed log; configure it once the config is read.
#[derive(Clone)]
pub struct Handle(Arc<Shared>);

/// The server's version as every place reports it (`--version`, the log header, the control
/// panel): the package version, plus the git revision the image was built from when the build
/// sets `FILEPARTY_REV` (the Dockerfile does; CI passes the 7-char rev of the pinned image tag).
pub fn version() -> &'static str {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| match option_env!("FILEPARTY_REV") {
        Some(rev) if !rev.is_empty() => format!("{} ({rev})", env!("CARGO_PKG_VERSION")),
        _ => env!("CARGO_PKG_VERSION").to_owned(),
    })
}

/// Install the log as the process's tracing subscriber: the terminal now, the file once
/// [`Handle::configure`] knows it. `RUST_LOG` narrows or widens what is logged (default info).
pub fn init() -> Handle {
    let shared = Arc::new(Shared {
        quiet: AtomicBool::new(false),
        color: AtomicBool::new(auto_color()),
        utc: AtomicBool::new(false),
        sink: Mutex::new(Sink::Early(Vec::new())),
        lost: AtomicU64::new(0),
    });
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(Out(shared.clone()))
        .try_init();
    Handle(shared)
}

fn auto_color() -> bool {
    std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
}

impl Handle {
    /// Apply the config: terminal settings, and the file (the early lines go to it first).
    /// Returns notes worth a warning (a pattern part we handle differently).
    pub fn configure(&self, o: &Opts) -> Result<Vec<String>, String> {
        let s = &self.0;
        s.quiet.store(o.quiet, Ordering::Relaxed);
        s.utc.store(o.utc, Ordering::Relaxed);
        s.color.store(
            match o.color {
                Color::Auto => auto_color(),
                Color::Always => true,
                Color::Never => false,
            },
            Ordering::Relaxed,
        );
        let mut notes = Vec::new();
        let mut sink = s.sink.lock().unwrap_or_else(|p| p.into_inner());
        let early = match std::mem::replace(&mut *sink, Sink::Off) {
            Sink::Early(v) => v,
            Sink::Off => Vec::new(),
            // configured before: the old writer ends when its channel is dropped
            Sink::On(_) => Vec::new(),
        };
        let Some(pattern) = o.file.as_deref().filter(|p| !p.is_empty()) else {
            return Ok(notes);
        };
        let mut pattern = pattern.to_owned();
        // upstream compresses `.xz` logs as it writes; ours writes plain text (readable while
        // the server runs) and compresses finished files with `lo-keep`
        for ext in [".xz", ".gz"] {
            if let Some(p) = pattern.strip_suffix(ext) {
                notes.push(format!(
                    "lo: the log is written uncompressed (to {p}); set lo-keep to gzip finished files"
                ));
                pattern = p.to_owned();
            }
        }
        jiff::fmt::strtime::format(&pattern, &s.now())
            .map_err(|e| format!("lo {pattern:?}: {e}"))?;
        let (tx, rx) = std::sync::mpsc::sync_channel(QUEUE);
        let w = file::Writer::new(pattern, o.keep, o.utc);
        std::thread::Builder::new()
            .name("log-file".into())
            .spawn(move || w.run(rx))
            .map_err(|e| format!("log writer: {e}"))?;
        for (at, text) in early {
            let _ = tx.try_send(file::Msg::Line { at, text });
        }
        *sink = Sink::On(tx);
        Ok(notes)
    }

    /// Close and reopen the file (SIGHUP; after logrotate moved it away).
    pub fn reopen(&self) {
        if let Sink::On(tx) = &*self.0.sink.lock().unwrap_or_else(|p| p.into_inner()) {
            let _ = tx.try_send(file::Msg::Reopen);
        }
    }

    /// Wait (briefly) until everything logged so far is in the file.
    pub fn flush(&self) {
        let tx = match &*self.0.sink.lock().unwrap_or_else(|p| p.into_inner()) {
            Sink::On(tx) => tx.clone(),
            _ => return,
        };
        let (ack, done) = std::sync::mpsc::sync_channel(1);
        if tx.send(file::Msg::Flush(ack)).is_ok() {
            let _ = done.recv_timeout(Duration::from_secs(2));
        }
    }
}

/// `2026-11-21 12:48:44.123`
fn stamp(at: &Zoned) -> String {
    format!(
        "{:04}-{:02}-{:02} {}",
        at.year(),
        at.month(),
        at.day(),
        clock(at)
    )
}

/// `12:48:44.123`
fn clock(at: &Zoned) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        at.hour(),
        at.minute(),
        at.second(),
        at.subsec_nanosecond() / 1_000_000
    )
}

/// The part of the server a target belongs to: the crate, without the `fp_` prefix, with a
/// few renamed to what they do.
fn category(target: &str) -> &str {
    let krate = target.split("::").next().unwrap_or(target);
    match krate {
        "copyparty_rs" => "server",
        "fp_db" => "index",
        "fp_thumb" => "thumbs",
        "fp_log" => "log",
        k => k.strip_prefix("fp_").unwrap_or(k),
    }
}

fn level_word(l: Level) -> &'static str {
    match l {
        Level::ERROR => "ERROR",
        Level::WARN => "WARN ",
        Level::INFO => "info ",
        Level::DEBUG => "debug",
        Level::TRACE => "trace",
    }
}

/// The message and the other fields of one event. An access line's `status` field only picks
/// its colour (the message already says it).
#[derive(Default)]
struct Fields {
    message: String,
    rest: String,
    status: Option<u64>,
    access: bool,
}

impl Fields {
    fn add(&mut self, name: &str, value: &dyn std::fmt::Display) {
        if !self.rest.is_empty() {
            self.rest.push_str(", ");
        }
        let _ = write!(self.rest, "{name}: {value}");
    }
}

impl Visit for Fields {
    fn record_str(&mut self, f: &Field, v: &str) {
        if f.name() == "message" {
            self.message.push_str(v);
        } else {
            self.add(f.name(), &v);
        }
    }

    fn record_u64(&mut self, f: &Field, v: u64) {
        if self.access && f.name() == "status" {
            self.status = Some(v);
        } else {
            self.add(f.name(), &v);
        }
    }

    fn record_debug(&mut self, f: &Field, v: &dyn std::fmt::Debug) {
        if f.name() == "message" {
            let _ = write!(self.message, "{v:?}");
        } else {
            self.add(f.name(), &format_args!("{v:?}"));
        }
    }
}

struct Out(Arc<Shared>);

impl<S: Subscriber> Layer<S> for Out {
    fn on_event(&self, ev: &Event<'_>, _: Context<'_, S>) {
        let meta = ev.metadata();
        let cat = category(meta.target());
        let mut f = Fields {
            access: cat == "access",
            ..Fields::default()
        };
        ev.record(&mut f);
        // continuation lines are indented: every line of the file still starts with a time or
        // with whitespace
        let msg = f.message.replace('\n', "\n        ");
        let tail = if f.rest.is_empty() {
            String::new()
        } else {
            format!("  ({})", f.rest)
        };
        let at = self.0.now();
        let level = *meta.level();
        let s = &self.0;
        if !s.quiet.load(Ordering::Relaxed) || level <= Level::WARN {
            let line = if s.color.load(Ordering::Relaxed) {
                let lc = match level {
                    Level::ERROR => "1;31",
                    Level::WARN => "1;33",
                    Level::INFO => "32",
                    _ => "2",
                };
                let mc = match f.status {
                    Some(500..) => "\x1b[31m",
                    Some(400..) => "\x1b[33m",
                    Some(300..) => "\x1b[2m",
                    _ => "",
                };
                format!(
                    "\x1b[2m{}\x1b[0m  \x1b[{lc}m{}\x1b[0m  \x1b[36m{cat:<8}\x1b[0m  {mc}{msg}\x1b[0m\x1b[2m{tail}\x1b[0m\n",
                    clock(&at),
                    level_word(level)
                )
            } else {
                format!(
                    "{}  {}  {cat:<8}  {msg}{tail}\n",
                    clock(&at),
                    level_word(level)
                )
            };
            let _ = std::io::stderr().lock().write_all(line.as_bytes());
        }
        let text = format!(
            "{}  {}  {cat:<8}  {msg}{tail}\n",
            stamp(&at),
            level_word(level)
        );
        s.to_file(at, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_by_shape() {
        assert_eq!(category("fp_http::shares"), "http");
        assert_eq!(category("fp_db::scan"), "index");
        assert_eq!(category("copyparty_rs"), "server");
        assert_eq!(category("access"), "access");
        assert_eq!(category("hyper::proto"), "hyper");
    }

    #[test]
    fn stamps() {
        let z: Zoned = "2026-11-21T09:05:03.042+01:00[Europe/Berlin]"
            .parse()
            .unwrap();
        assert_eq!(stamp(&z), "2026-11-21 09:05:03.042");
    }
}
