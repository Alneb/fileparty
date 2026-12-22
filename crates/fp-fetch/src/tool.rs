//! Running aria2c and curl for one download.
//!
//! Everything about the request goes to the tool through its stdin (aria2's input file, curl's
//! config), never on the command line: other users of the machine can read command lines, and
//! links and headers hold keys. The tool works inside the download's own staging folder.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use rustix::fs::{AtFlags, Mode, OFlags};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::watch;

use crate::guard::Guard;
use crate::input::Request;
use crate::{Engine, Progress, name};

/// What curl writes: the file, and the answers' headers (name, length).
const DATA: &str = "data";
const HEADERS: &str = "headers";
/// How long a stopped tool gets to save what it has.
const GRACE: Duration = Duration::from_secs(8);

/// The programs, as found at startup.
#[derive(Debug, Clone, Default)]
pub struct Tools {
    pub aria2: Option<PathBuf>,
    pub curl: Option<PathBuf>,
}

impl Tools {
    pub fn discover() -> Tools {
        Tools {
            aria2: fp_sandbox::which("aria2c"),
            curl: fp_sandbox::which("curl"),
        }
    }

    /// The tool for `r`: aria2 for a plain address (several connections, resumes well), curl
    /// for the rest.
    pub fn pick(&self, r: &Request) -> Result<Engine, String> {
        match (&self.aria2, &self.curl) {
            (Some(_), _) if !r.needs_curl() => Ok(Engine::Aria2),
            (_, Some(_)) => Ok(Engine::Curl),
            (Some(_), None) => Err("this request needs curl, which is not installed here".into()),
            (None, None) => Err("neither aria2 nor curl is installed on the server".into()),
        }
    }

    fn path(&self, e: Engine) -> Option<&Path> {
        match e {
            Engine::Aria2 => self.aria2.as_deref(),
            Engine::Curl => self.curl.as_deref(),
        }
    }
}

/// How a run ended.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    /// Finished: the file's name inside the staging folder, and the name it should get.
    Done {
        staged: String,
        name: String,
    },
    /// Stopped by us; what was received stays for the next run.
    Stopped,
    Failed(String),
}

/// One run's settings that are not the request's.
pub struct Run<'a> {
    /// The run's name for the guard.
    pub id: &'a str,
    pub tools: &'a Tools,
    pub guard: &'a Guard,
    pub engine: Engine,
    pub req: &'a Request,
    pub dir: &'a File,
    pub max_size: Option<u64>,
}

fn aria2_args(g: &Guard) -> Vec<String> {
    let mut a: Vec<String> = [
        "--no-conf",
        "--no-netrc",
        "--input-file=-",
        "--dir=.",
        "--proxy-method=tunnel",
        "--continue=true",
        "--auto-file-renaming=false",
        "--allow-overwrite=false",
        "--content-disposition-default-utf8=true",
        "--follow-torrent=false",
        "--follow-metalink=false",
        "--file-allocation=none",
        "--max-connection-per-server=8",
        "--split=8",
        "--min-split-size=8M",
        "--max-tries=6",
        "--retry-wait=5",
        "--connect-timeout=30",
        "--timeout=60",
        "--auto-save-interval=15",
        "--summary-interval=1",
        "--human-readable=false",
        "--enable-color=false",
        "--console-log-level=error",
        "--download-result=hide",
    ]
    .map(str::to_owned)
    .to_vec();
    a.push(format!("--all-proxy=http://127.0.0.1:{}", g.port()));
    a
}

/// aria2's input file: the address, then its options, one per indented line. (The request was
/// checked for line breaks when it was read.)
fn aria2_input(r: &Request, g: &Guard, run: &str) -> String {
    let mut s = format!(
        "{}\n all-proxy-user={run}\n all-proxy-passwd={}\n",
        r.url,
        g.secret()
    );
    for (k, v) in &r.headers {
        s.push_str(&format!(" header={k}: {v}\n"));
    }
    if r.insecure {
        s.push_str(" check-certificate=false\n");
    }
    if let Some(n) = r.connections {
        s.push_str(&format!(" split={n}\n max-connection-per-server={n}\n"));
    }
    if let Some(c) = &r.checksum {
        s.push_str(&format!(" checksum={c}\n"));
    }
    if let Some(n) = r.limit {
        s.push_str(&format!(" max-download-limit={n}\n"));
    }
    if let Some(n) = &r.name {
        s.push_str(&format!(" out={n}\n"));
    }
    s
}

/// A value for curl's config file.
fn quoted(v: &str) -> String {
    let mut s = String::from("\"");
    for c in v.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            '\r' => s.push_str("\\r"),
            '\t' => s.push_str("\\t"),
            c => s.push(c),
        }
    }
    s.push('"');
    s
}

fn curl_config(r: &Request, g: &Guard, run: &str) -> String {
    let mut s = format!(
        "url = {}\noutput = \"{DATA}\"\ndump-header = \"{HEADERS}\"\nproxy = \"http://127.0.0.1:{}\"\nproxy-user = \"{run}:{}\"\n",
        quoted(&r.url),
        g.port(),
        g.secret()
    );
    s.push_str(
        "proxytunnel\nsuppress-connect-headers\nsilent\nshow-error\nfail\nlocation\ngloboff\nmax-redirs = 10\nproto = \"=http,https,ftp\"\nconnect-timeout = 30\nspeed-limit = 1\nspeed-time = 120\nretry = 5\n",
    );
    let sends = r.body.is_some() || !r.form.is_empty();
    // only a plain GET can go on where it stopped
    if !sends && (r.method.is_empty() || r.method == "GET") {
        s.push_str("continue-at = -\n");
    }
    if !r.method.is_empty() && !(r.method == "GET" && !sends) && !(r.method == "POST" && sends) {
        s.push_str(&format!("request = {}\n", quoted(&r.method)));
    }
    for (k, v) in &r.headers {
        s.push_str(&format!("header = {}\n", quoted(&format!("{k}: {v}"))));
    }
    if let Some(b) = &r.body {
        s.push_str(&format!("data-raw = {}\n", quoted(b)));
    }
    for (k, v) in &r.form {
        s.push_str(&format!("form-string = {}\n", quoted(&format!("{k}={v}"))));
    }
    if let Some(u) = &r.user {
        s.push_str(&format!("user = {}\n", quoted(u)));
    }
    if r.insecure {
        s.push_str("insecure\n");
    }
    if let Some(n) = r.limit {
        s.push_str(&format!("limit-rate = {n}\n"));
    }
    s
}

/// `[#2089b0 8503296B/30000000B(28%) CN:1 DL:4224127B ETA:5s]`
fn aria2_progress(line: &str) -> Option<Progress> {
    let rest = line.trim().strip_prefix("[#")?;
    let mut it = rest.split_whitespace().skip(1);
    let (done, total) = it.next()?.split_once('/')?;
    let bytes = |s: &str| s.split('B').next()?.parse::<u64>().ok();
    let speed = it
        .find_map(|w| w.strip_prefix("DL:"))
        .and_then(bytes)
        .unwrap_or(0);
    Some(Progress {
        done: bytes(done)?,
        total: bytes(total).filter(|t| *t > 0),
        speed,
    })
}

/// Lets a stopping child save its state, then makes sure it is gone.
async fn stop(child: &mut Child) {
    if let Some(pid) = child
        .id()
        .and_then(|p| i32::try_from(p).ok())
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    if tokio::time::timeout(GRACE, child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
}

fn file_size(dir: &File, name: &str) -> Option<u64> {
    let st = rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    u64::try_from(st.st_size).ok()
}

fn read_small(dir: &File, name: &str) -> String {
    let Ok(fd) = rustix::fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return String::new();
    };
    let mut buf = Vec::new();
    use std::io::Read as _;
    let _ = File::from(fd).take(256 << 10).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// The one file aria2 left (its control files aside).
fn staged_file(dir: &File) -> Option<String> {
    // opened anew: `dir` may be a path-only handle, which cannot be listed
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let list = rustix::fs::openat(dir, ".", flags, Mode::empty()).ok()?;
    let entries = rustix::fs::Dir::new(list).ok()?;
    let mut best: Option<(u64, String)> = None;
    for e in entries.flatten() {
        let Ok(n) = e.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if n == "." || n == ".." || n.ends_with(".aria2") || n == HEADERS {
            continue;
        }
        let Ok(st) = rustix::fs::statat(dir, &n, AtFlags::SYMLINK_NOFOLLOW) else {
            continue;
        };
        if rustix::fs::FileType::from_raw_mode(st.st_mode) != rustix::fs::FileType::RegularFile {
            continue;
        }
        let sz = u64::try_from(st.st_size).unwrap_or(0);
        if best.as_ref().is_none_or(|(b, _)| sz >= *b) {
            best = Some((sz, n));
        }
    }
    best.map(|(_, n)| n)
}

/// What went wrong, in words, from the tool's exit code and its last lines.
fn explain(engine: Engine, code: Option<i32>, text: &str) -> String {
    let status = text
        .split("status=")
        .nth(1)
        .or_else(|| text.split("returned error: ").nth(1));
    let http: Option<u16> = status.and_then(|s| {
        s.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .ok()
    });
    let words = match (engine, code, http) {
        (_, _, Some(401 | 403)) => "the server refused: it wants a login, or the link has expired",
        (_, _, Some(404 | 410)) | (Engine::Aria2, Some(3), _) => "the server has no such file",
        (_, _, Some(429)) => "the server says there were too many requests; try again later",
        (_, _, Some(500..)) => "the other server has a problem of its own; try again later",
        (Engine::Aria2, Some(2), _) | (Engine::Curl, Some(28), _) => "the server stopped answering",
        (Engine::Aria2, Some(9), _) => "the disk is full",
        (Engine::Aria2, Some(24), _) => "the server wants a login",
        (Engine::Aria2, Some(32), _) => "the file arrived, but its checksum is another one",
        (Engine::Curl, Some(35 | 51 | 58 | 60), _) => {
            "the server's certificate is not valid (add -k to the curl command to download anyway)"
        }
        (Engine::Curl, Some(47), _) | (Engine::Aria2, Some(23), _) => "too many redirects",
        (Engine::Curl, Some(63), _) => "the file is larger than allowed",
        (Engine::Curl, Some(33), _) => {
            "the server cannot continue a stopped download; start it again"
        }
        _ => "",
    };
    let detail = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| l.contains("errorCode=") || l.starts_with("curl:"))
        .map(|l| {
            let l = l.rsplit("] ").next().unwrap_or(l);
            let l = l.strip_prefix("curl: ").unwrap_or(l);
            l.chars().take(200).collect::<String>()
        });
    match (words, detail) {
        ("", Some(d)) => d,
        ("", None) => match code {
            Some(c) => format!("the download tool stopped with code {c}"),
            None => "the download tool was stopped by the system".into(),
        },
        (w, _) => match http {
            Some(h) => format!("{w} (HTTP {h})"),
            None => w.to_owned(),
        },
    }
}

/// Downloads until the end, a stop, or an error. `on` gets the progress about once a second.
///
/// Called from a runtime task, never from a blocking thread: the child is tied to the life of the
/// thread that starts it.
pub async fn run(r: Run<'_>, mut stopped: watch::Receiver<bool>, on: impl Fn(Progress)) -> End {
    let Some(prog) = r.tools.path(r.engine) else {
        return End::Failed("the download tool is not installed on the server".into());
    };
    let (args, input) = match r.engine {
        Engine::Aria2 => (aria2_args(r.guard), aria2_input(r.req, r.guard, r.id)),
        Engine::Curl => (
            ["-q", "--config", "-"].map(str::to_owned).to_vec(),
            curl_config(r.req, r.guard, r.id),
        ),
    };
    let _ = r.guard.reason(r.id); // an earlier run's
    let cmd = fp_sandbox::net_command(prog, r.dir, r.guard.port(), r.max_size);
    let spawned = cmd.map(Command::from).and_then(|mut c| {
        c.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
    });
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => return End::Failed(format!("cannot start {}: {e}", prog.display())),
    };
    if let Some(mut i) = child.stdin.take() {
        let _ = i.write_all(input.as_bytes()).await;
    }
    let (Some(out), Some(mut err)) = (child.stdout.take(), child.stderr.take()) else {
        return End::Failed("the download tool has no output".into());
    };
    let errors = tokio::spawn(async move {
        let mut b = Vec::new();
        let _ = (&mut err).take(64 << 10).read_to_end(&mut b).await;
        let _ = tokio::io::copy(&mut err, &mut tokio::io::sink()).await;
        String::from_utf8_lossy(&b).into_owned()
    });
    let mut lines = BufReader::new(out).lines();
    let mut said = String::new();
    let mut open = true;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut before: Option<u64> = None;
    let status = loop {
        tokio::select! {
            l = lines.next_line(), if open => match l {
                Ok(Some(l)) => match aria2_progress(&l) {
                    Some(p) => on(p),
                    None if said.len() < 64 << 10 && l.contains("rror") => {
                        said.push_str(&l);
                        said.push('\n');
                    }
                    None => {}
                },
                _ => open = false,
            },
            _ = tick.tick(), if r.engine == Engine::Curl => {
                let done = file_size(r.dir, DATA).unwrap_or(0);
                let head = read_small(r.dir, HEADERS);
                // a continued download's length is what was left
                let total = name::range_total(&head).or_else(|| name::length(&head));
                let speed = before.map_or(0, |b| done.saturating_sub(b));
                before = Some(done);
                on(Progress { done, total: total.filter(|t| *t >= done), speed });
            }
            s = child.wait() => break s,
            () = async { let _ = stopped.wait_for(|s| *s).await; } => {
                stop(&mut child).await;
                return End::Stopped;
            }
        }
    };
    while open {
        match tokio::time::timeout(Duration::from_secs(2), lines.next_line()).await {
            Ok(Ok(Some(l))) => {
                if said.len() < 64 << 10 && l.contains("rror") {
                    said.push_str(&l);
                    said.push('\n');
                }
            }
            _ => open = false,
        }
    }
    said.push_str(&errors.await.unwrap_or_default());
    match status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            // the guard knows better why a connection was refused than the tool does
            let why = r
                .guard
                .reason(r.id)
                .unwrap_or_else(|| explain(r.engine, s.code(), &said));
            return End::Failed(why);
        }
        Err(e) => return End::Failed(format!("the download tool: {e}")),
    }
    let staged = match r.engine {
        Engine::Curl => file_size(r.dir, DATA).map(|_| DATA.to_owned()),
        Engine::Aria2 => staged_file(r.dir),
    };
    let Some(staged) = staged else {
        return End::Failed("the server sent nothing".into());
    };
    // a quick download ends before its first progress line
    if let Some(n) = file_size(r.dir, &staged) {
        on(Progress {
            done: n,
            total: Some(n),
            speed: 0,
        });
    }
    let name = r
        .req
        .name
        .clone()
        .or_else(|| match r.engine {
            Engine::Curl => name::from_headers(&read_small(r.dir, HEADERS)),
            Engine::Aria2 => Some(name::clean(&staged)),
        })
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| name::from_url(&r.req.url));
    End::Done { staged, name }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_lines() {
        let p =
            aria2_progress("[#b162dd 8503296B/30000000B(28%) CN:1 DL:4224127B ETA:5s]").unwrap();
        assert_eq!(
            (p.done, p.total, p.speed),
            (8_503_296, Some(30_000_000), 4_224_127)
        );
        let p = aria2_progress("[#b162dd 100B/0B CN:1 DL:5B]").unwrap();
        assert_eq!((p.done, p.total), (100, None));
        assert!(aria2_progress("FILE: ./x").is_none());
    }

    #[test]
    fn config_values_cannot_leave_their_quotes() {
        assert_eq!(quoted("a\"\nurl = \"x\\"), "\"a\\\"\\nurl = \\\"x\\\\\"");
    }

    #[test]
    fn errors_in_words() {
        let t = "x [ERROR] CUID#7 - Download aborted. URI=http://h/\nException: [A.cc:1] errorCode=22 URI=http://h/\n  -> [B.cc:2] errorCode=22 The response status is not successful. status=403";
        assert!(explain(Engine::Aria2, Some(22), t).contains("HTTP 403"));
        assert!(
            explain(
                Engine::Curl,
                Some(22),
                "curl: (22) The requested URL returned error: 404"
            )
            .contains("no such file")
        );
        assert_eq!(
            explain(Engine::Curl, Some(7), "curl: (7) Failed"),
            "(7) Failed"
        );
    }
}
