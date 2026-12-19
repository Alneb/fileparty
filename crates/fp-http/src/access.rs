//! The access log: one line per request, written when it is over, saying who asked for what,
//! the answer, how much went each way, how long it took and how fast. A transfer still running
//! after a minute gets a progress line each minute, so a long download or upload shows in the
//! log while it happens. A response the client stopped reading is marked as such.
//!
//! ```text
//! alice@10.0.0.5  GET /music/a.flac  200 OK, sent 4.2 MiB in 1.3 s (3.2 MiB/s)
//! 10.0.0.9  GET /big.iso  200 OK, but the client left after 1.1 GiB of 4.0 GiB (2 min 05 s)
//! alice@10.0.0.5  PUT /in/x.bin  still receiving: 2.0 GiB so far, 1 min 00 s (34 MiB/s)
//! ```
//!
//! The record lives as long as either body (request or response): the line is written when the
//! last of them is dropped, i.e. after the last byte went out or the connection ended.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes, HttpBody};
use axum::response::Response;
use fp_log::human;
use http_body::{Frame, SizeHint};

/// A running transfer gets a progress line this often.
const PROGRESS: Duration = Duration::from_secs(60);

pub(crate) struct Access {
    t0: Instant,
    /// `alice@10.0.0.5`, or the address alone for anonymous requests.
    who: String,
    /// `GET /music/a.flac?x` (control characters escaped, no passwords).
    what: String,
    status: AtomicU16,
    sent: AtomicU64,
    recv: AtomicU64,
    /// The response's announced length; `u64::MAX` when unknown (streamed).
    total: AtomicU64,
    /// The response body reached its end.
    complete: AtomicBool,
    /// Milliseconds after `t0` of the last progress line.
    noted: AtomicU64,
}

/// Start the record of a request, unless access lines are off or `lf-url` skips this URL.
pub(crate) fn start(
    skip: Option<&fp_config::volflags::Pattern>,
    ip: std::net::IpAddr,
    user: Option<&str>,
    method: &str,
    url: &str,
) -> Option<Arc<Access>> {
    if !tracing::enabled!(target: "access", tracing::Level::INFO)
        || skip.is_some_and(|p| p.0.is_match(url))
    {
        return None;
    }
    Some(Arc::new(Access {
        t0: Instant::now(),
        who: match user {
            Some(u) => format!("{}@{ip}", escape(u)),
            None => ip.to_string(),
        },
        what: format!("{method} {}", escape(url)),
        status: AtomicU16::new(0),
        sent: AtomicU64::new(0),
        recv: AtomicU64::new(0),
        total: AtomicU64::new(u64::MAX),
        complete: AtomicBool::new(false),
        noted: AtomicU64::new(0),
    }))
}

/// Control characters (a file named with a newline) must not forge log lines.
fn escape(s: &str) -> String {
    if !s.chars().any(char::is_control) {
        return s.to_owned();
    }
    s.chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Dir {
    In,
    Out,
}

impl Access {
    /// The request body, counted.
    pub(crate) fn request(self: &Arc<Self>, body: Body) -> Body {
        Body::new(Counted {
            inner: body,
            rec: self.clone(),
            dir: Dir::In,
            ended: false,
        })
    }

    /// The response, its status noted and its body counted.
    pub(crate) fn response(self: &Arc<Self>, resp: Response, head: bool) -> Response {
        self.status.store(resp.status().as_u16(), Ordering::Relaxed);
        let (parts, body) = resp.into_parts();
        // Streamed bodies (a file, an archive) have no exact size hint; their announced
        // Content-Length is what the progress and "client left after X of Y" lines need.
        let total = body.size_hint().exact().or_else(|| {
            parts
                .headers
                .get(axum::http::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok())
        });
        if let Some(n) = total {
            self.total.store(n, Ordering::Relaxed);
        }
        // nothing to send (HEAD, 304, an empty body): hyper may never poll it
        let ended = head || body.is_end_stream();
        if ended {
            self.complete.store(true, Ordering::Relaxed);
        }
        Response::from_parts(
            parts,
            Body::new(Counted {
                inner: body,
                rec: self.clone(),
                dir: Dir::Out,
                ended,
            }),
        )
    }

    fn add(&self, dir: Dir, n: usize) {
        let ctr = match dir {
            Dir::In => &self.recv,
            Dir::Out => &self.sent,
        };
        let so_far = ctr.fetch_add(n as u64, Ordering::Relaxed) + n as u64;
        let ms = self.t0.elapsed().as_millis() as u64;
        let last = self.noted.load(Ordering::Relaxed);
        if ms.saturating_sub(last) >= PROGRESS.as_millis() as u64
            && self
                .noted
                .compare_exchange(last, ms, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            self.progress(dir, so_far);
        }
    }

    fn progress(&self, dir: Dir, so_far: u64) {
        let el = self.t0.elapsed();
        let of = match (dir, self.total.load(Ordering::Relaxed)) {
            (Dir::Out, t) if t != u64::MAX => format!(" of {}", human::bytes(t)),
            _ => String::new(),
        };
        let verb = match dir {
            Dir::In => "receiving",
            Dir::Out => "sending",
        };
        tracing::info!(
            target: "access",
            "{}  {}  still {verb}: {}{of} so far, {}{}",
            self.who,
            self.what,
            human::bytes(so_far),
            human::duration(el),
            paren(human::speed(so_far, el)),
        );
    }

    fn line(&self) -> String {
        let el = self.t0.elapsed();
        let code = self.status.load(Ordering::Relaxed);
        let status = axum::http::StatusCode::from_u16(code)
            .ok()
            .and_then(|s| s.canonical_reason().map(|r| format!("{code} {r}")))
            .unwrap_or_else(|| code.to_string());
        let (sent, recv) = (
            self.sent.load(Ordering::Relaxed),
            self.recv.load(Ordering::Relaxed),
        );
        let total = self.total.load(Ordering::Relaxed);
        let took = human::duration(el);
        let head = format!("{}  {}  {status}", self.who, self.what);
        if !self.complete.load(Ordering::Relaxed) {
            let of = if total != u64::MAX {
                format!(" of {}", human::bytes(total))
            } else {
                String::new()
            };
            return format!(
                "{head}, but the client left after {}{of} ({took})",
                human::bytes(sent)
            );
        }
        // a few hundred bytes of JSON or HTML are not worth a speed
        let mut parts = Vec::new();
        if recv > 0 {
            parts.push(format!("received {}", human::bytes(recv)));
        }
        if sent > 0 {
            parts.push(format!("sent {}", human::bytes(sent)));
        }
        let speed = paren(human::speed(recv.max(sent), el));
        if parts.is_empty() {
            format!("{head} in {took}")
        } else {
            format!("{head}, {} in {took}{speed}", parts.join(", "))
        }
    }
}

fn paren(s: Option<String>) -> String {
    s.map(|s| format!(" ({s})")).unwrap_or_default()
}

impl Drop for Access {
    fn drop(&mut self) {
        let status = self.status.load(Ordering::Relaxed);
        tracing::info!(target: "access", status = u64::from(status), "{}", self.line());
    }
}

struct Counted {
    inner: Body,
    rec: Arc<Access>,
    dir: Dir,
    ended: bool,
}

impl HttpBody for Counted {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let r = Pin::new(&mut self.inner).poll_frame(cx);
        match &r {
            Poll::Ready(Some(Ok(f))) => {
                if let Some(d) = f.data_ref() {
                    self.rec.add(self.dir, d.len());
                }
            }
            Poll::Ready(None) => {
                self.ended = true;
                if self.dir == Dir::Out {
                    self.rec.complete.store(true, Ordering::Relaxed);
                }
            }
            _ => {}
        }
        r
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        // hyper stops polling once the announced length went out, without asking for the end
        if self.dir == Dir::Out && !self.ended {
            let t = self.rec.total.load(Ordering::Relaxed);
            if (t != u64::MAX && self.rec.sent.load(Ordering::Relaxed) >= t)
                || self.inner.is_end_stream()
            {
                self.rec.complete.store(true, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    fn rec(user: Option<&str>, url: &str) -> Arc<Access> {
        Arc::new(Access {
            t0: Instant::now(),
            who: match user {
                Some(u) => format!("{u}@10.0.0.5"),
                None => "10.0.0.5".into(),
            },
            what: format!("GET {}", escape(url)),
            status: AtomicU16::new(200),
            sent: AtomicU64::new(0),
            recv: AtomicU64::new(0),
            total: AtomicU64::new(u64::MAX),
            complete: AtomicBool::new(true),
            noted: AtomicU64::new(0),
        })
    }

    #[test]
    fn lines_read_well() {
        let r = rec(Some("alice"), "/music/a.flac");
        r.sent.store(4400 << 10, Ordering::Relaxed);
        let l = r.line();
        assert!(
            l.starts_with("alice@10.0.0.5  GET /music/a.flac  200 OK, sent 4.3 MiB in "),
            "{l}"
        );
        let r = rec(None, "/big.iso");
        r.complete.store(false, Ordering::Relaxed);
        r.sent.store(1 << 30, Ordering::Relaxed);
        r.total.store(4 << 30, Ordering::Relaxed);
        assert!(
            r.line().starts_with(
                "10.0.0.5  GET /big.iso  200 OK, but the client left after 1.0 GiB of 4.0 GiB ("
            ),
            "{}",
            r.line()
        );
        let r = rec(None, "/");
        r.status.store(304, Ordering::Relaxed);
        assert!(
            r.line()
                .starts_with("10.0.0.5  GET /  304 Not Modified in ")
        );
        assert_eq!(escape("a\nb"), "a\\nb", "no forged lines");
    }

    #[test]
    fn skipped_urls_and_disabled_logging() {
        let p = fp_config::volflags::Pattern(
            regex::Regex::new(fp_config::global::LF_URL_DEFAULT).unwrap(),
        );
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        // no subscriber in this test: access lines are off, nothing is recorded
        assert!(start(None, ip, None, "GET", "/x").is_none());
        assert!(p.0.is_match("/.cpr/ui/assets/a.js"));
        assert!(p.0.is_match("/music/a.jpg?th=w"));
        assert!(!p.0.is_match("/music/a.jpg"));
    }
}
