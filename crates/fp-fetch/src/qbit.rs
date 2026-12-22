//! A client for qBittorrent's Web API (v2, qBittorrent 4.1 and newer): torrents go to a
//! qBittorrent that is already running, and show up in the same list as the other downloads.
//! Blocking: call it from the blocking pool.

use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;

/// Where it is and how to sign in.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// `http://host:8080`, without a trailing slash.
    pub url: String,
    pub user: Option<String>,
    /// With a user: the password. Without one: an API key (qBittorrent 5.2 and newer).
    pub password: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum QbitError {
    #[error("qBittorrent does not answer: {0}")]
    Unreachable(String),
    #[error("qBittorrent refused the login; check fetch-qbt-user and fetch-qbt-pw")]
    Login,
    #[error("qBittorrent: {0}")]
    Refused(String),
}

type Result<T> = std::result::Result<T, QbitError>;

/// A torrent, as `/torrents/info` lists it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Torrent {
    pub hash: String,
    pub name: String,
    pub size: i64,
    pub progress: f64,
    pub dlspeed: i64,
    pub upspeed: i64,
    pub state: String,
    pub eta: i64,
    pub added_on: i64,
    pub completion_on: i64,
    pub content_path: String,
    pub save_path: String,
    pub num_seeds: i64,
    pub num_leechs: i64,
    pub ratio: f64,
    pub tags: String,
}

/// A torrent's state in the words the page uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Queued,
    Downloading,
    /// Looking for peers or for the torrent's own description.
    Searching,
    Checking,
    Paused,
    Seeding,
    Done,
    Failed,
}

impl Torrent {
    pub fn state(&self) -> State {
        match self.state.as_str() {
            "downloading" | "forcedDL" => State::Downloading,
            "metaDL" | "forcedMetaDL" | "stalledDL" => State::Searching,
            "queuedDL" | "allocating" => State::Queued,
            "checkingDL" | "checkingUP" | "checkingResumeData" | "moving" => State::Checking,
            "pausedDL" | "stoppedDL" => State::Paused,
            "uploading" | "forcedUP" | "stalledUP" | "queuedUP" => State::Seeding,
            "pausedUP" | "stoppedUP" => State::Done,
            "error" | "missingFiles" => State::Failed,
            _ if self.progress >= 1.0 => State::Done,
            _ => State::Queued,
        }
    }

    pub fn tagged(&self, tag: &str) -> bool {
        self.tags.split(',').any(|t| t.trim() == tag)
    }
}

/// What to add.
pub enum Source<'a> {
    /// A magnet link or the address of a `.torrent`.
    Link(&'a str),
    /// The content of a `.torrent`.
    File(&'a [u8]),
}

pub struct Client {
    set: Settings,
    agent: ureq::Agent,
    /// One sign-in at a time.
    login: Mutex<()>,
}

/// A form's text is safe inside a multipart body with a random boundary.
struct Multipart {
    boundary: String,
    body: Vec<u8>,
}

impl Multipart {
    fn new() -> Multipart {
        let r: String = rand::random::<[u8; 16]>()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Multipart {
            boundary: format!("fileparty-{r}"),
            body: Vec::new(),
        }
    }

    fn part(&mut self, head: &str, data: &[u8]) {
        self.body.extend(
            format!(
                "--{}\r\nContent-Disposition: form-data; {head}\r\n\r\n",
                self.boundary
            )
            .bytes(),
        );
        self.body.extend(data);
        self.body.extend(b"\r\n");
    }

    fn text(&mut self, name: &str, value: &str) {
        self.part(&format!("name=\"{name}\""), value.as_bytes());
    }

    fn finish(mut self) -> (String, Vec<u8>) {
        self.body
            .extend(format!("--{}--\r\n", self.boundary).bytes());
        (
            format!("multipart/form-data; boundary={}", self.boundary),
            self.body,
        )
    }
}

impl Client {
    pub fn new(mut set: Settings) -> Client {
        set.url.truncate(set.url.trim_end_matches('/').len());
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(12)))
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .new_agent();
        Client {
            set,
            agent,
            login: Mutex::new(()),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}/api/v2/{path}", self.set.url)
    }

    /// One call; signs in first when qBittorrent asks for it.
    fn call(&self, path: &str, body: Option<(&str, &[u8])>) -> Result<(u16, String)> {
        let once = || -> Result<(u16, String)> {
            let gone = |e: ureq::Error| QbitError::Unreachable(e.to_string());
            // qBittorrent takes a call without its own address as Referer for a cross-site one
            let key = match (&self.set.user, &self.set.password) {
                (None, Some(k)) => Some(format!("Bearer {k}")),
                _ => None,
            };
            let mut res = match body {
                None => {
                    let mut q = self
                        .agent
                        .get(self.url(path))
                        .header("Referer", &self.set.url);
                    if let Some(k) = &key {
                        q = q.header("Authorization", k);
                    }
                    q.call().map_err(gone)?
                }
                Some((ct, b)) => {
                    let mut q = self
                        .agent
                        .post(self.url(path))
                        .header("Referer", &self.set.url)
                        .header("Content-Type", ct);
                    if let Some(k) = &key {
                        q = q.header("Authorization", k);
                    }
                    q.send(b).map_err(gone)?
                }
            };
            let text = res
                .body_mut()
                .with_config()
                .limit(64 << 20)
                .read_to_string()
                .map_err(gone)?;
            Ok((res.status().as_u16(), text))
        };
        let first = once()?;
        if !matches!(first.0, 401 | 403) {
            return Ok(first);
        }
        let (Some(u), Some(p)) = (&self.set.user, &self.set.password) else {
            return Err(QbitError::Login);
        };
        {
            let _one = self.login.lock().unwrap_or_else(|e| e.into_inner());
            let mut res = self
                .agent
                .post(self.url("auth/login"))
                .header("Referer", &self.set.url)
                .send_form([("username", u.as_str()), ("password", p.as_str())])
                .map_err(|e| QbitError::Unreachable(e.to_string()))?;
            let said = res.body_mut().read_to_string().unwrap_or_default();
            if !res.status().is_success() || said.trim() == "Fails." {
                return Err(QbitError::Login);
            }
        }
        match once()? {
            (401 | 403, _) => Err(QbitError::Login),
            r => Ok(r),
        }
    }

    fn done(r: (u16, String)) -> Result<()> {
        match r {
            (200..=299, t) if t.trim() == "Fails." => Err(QbitError::Refused(
                "it did not take the torrent (not a valid one, or already there)".into(),
            )),
            (200..=299, _) => Ok(()),
            (409, _) => Err(QbitError::Refused("this torrent is already there".into())),
            (415, _) => Err(QbitError::Refused(
                "this is not a valid torrent file".into(),
            )),
            (s, t) => Err(QbitError::Refused(format!(
                "HTTP {s} {}",
                t.trim().chars().take(120).collect::<String>()
            ))),
        }
    }

    pub fn version(&self) -> Result<String> {
        let (s, t) = self.call("app/version", None)?;
        if s != 200 {
            return Err(QbitError::Refused(format!("HTTP {s}")));
        }
        Ok(t.trim().chars().take(40).collect())
    }

    /// Every torrent it has.
    pub fn list(&self) -> Result<Vec<Torrent>> {
        let (s, t) = self.call("torrents/info", None)?;
        if s != 200 {
            return Err(QbitError::Refused(format!("HTTP {s}")));
        }
        serde_json::from_str(&t)
            .map_err(|_| QbitError::Refused("the answer is not a list of torrents".into()))
    }

    /// Adds a torrent. `dir`: the folder to save in, as qBittorrent sees it (its default when
    /// `None`).
    pub fn add(&self, what: &Source<'_>, dir: Option<&str>, tag: &str) -> Result<()> {
        let mut m = Multipart::new();
        match what {
            Source::Link(l) => m.text("urls", l),
            Source::File(b) => m.part(
                "name=\"torrents\"; filename=\"upload.torrent\"\r\nContent-Type: application/x-bittorrent",
                b,
            ),
        }
        if let Some(d) = dir {
            m.text("savepath", d);
            // otherwise a category or its automatic mode may decide the folder
            m.text("autoTMM", "false");
        }
        m.text("tags", tag);
        let (ct, body) = m.finish();
        Client::done(self.call("torrents/add", Some((&ct, &body)))?)
    }

    fn act(&self, what: &str, hash: &str, more: &str) -> Result<u16> {
        // from the page's address: only what a hash can be
        if !(hash.len() == 40 || hash.len() == 64) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(QbitError::Refused("no such torrent".into()));
        }
        let form = format!("hashes={hash}{more}");
        let r = self.call(
            &format!("torrents/{what}"),
            Some(("application/x-www-form-urlencoded", form.as_bytes())),
        )?;
        let s = r.0;
        if s != 404 {
            Client::done(r)?;
        }
        Ok(s)
    }

    /// qBittorrent 5 calls these stop and start, 4 pause and resume.
    pub fn pause(&self, hash: &str) -> Result<()> {
        if self.act("stop", hash, "")? == 404 {
            self.act("pause", hash, "")?;
        }
        Ok(())
    }

    pub fn resume(&self, hash: &str) -> Result<()> {
        if self.act("start", hash, "")? == 404 {
            self.act("resume", hash, "")?;
        }
        Ok(())
    }

    pub fn remove(&self, hash: &str, files: bool) -> Result<()> {
        self.act("delete", hash, &format!("&deleteFiles={files}"))?;
        Ok(())
    }
}

/// Pairs of the same folder: here (a vpath without outer slashes) and in qBittorrent.
#[derive(Debug, Clone, Default)]
pub struct Folders(pub Vec<(String, String)>);

/// `path` below `base`: what follows it, without a leading slash.
fn below<'a>(path: &'a str, base: &str) -> Option<&'a str> {
    let base = base.trim_end_matches('/');
    if base.is_empty() {
        return Some(path.trim_start_matches('/'));
    }
    match path.strip_prefix(base)? {
        "" => Some(""),
        r => r.strip_prefix('/'),
    }
}

fn swap<'a>(path: &str, pairs: impl Iterator<Item = (&'a String, &'a String)>) -> Option<String> {
    pairs
        .filter_map(|(from, to)| Some((from.len(), below(path, from)?, to)))
        .max_by_key(|(n, _, _)| *n)
        .map(|(_, rest, to)| match rest {
            "" => to.clone(),
            r => format!("{}/{r}", to.trim_end_matches('/')),
        })
}

impl Folders {
    /// The folder `vpath` as qBittorrent sees it.
    pub fn theirs(&self, vpath: &str) -> Option<String> {
        swap(vpath.trim_matches('/'), self.0.iter().map(|(a, b)| (a, b)))
    }

    /// The vpath of a path qBittorrent reports.
    pub fn ours(&self, path: &str) -> Option<String> {
        swap(
            path.trim_end_matches('/'),
            self.0.iter().map(|(a, b)| (b, a)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};

    #[test]
    fn folders_both_ways() {
        let f = Folders(vec![
            ("media/incoming".into(), "/data".into()),
            ("media/incoming/tv".into(), "/tv".into()),
        ]);
        assert_eq!(f.theirs("/media/incoming/").as_deref(), Some("/data"));
        assert_eq!(f.theirs("media/incoming/a/b").as_deref(), Some("/data/a/b"));
        assert_eq!(f.theirs("media/incoming/tv/x").as_deref(), Some("/tv/x"));
        assert_eq!(f.theirs("media/incoming2"), None);
        assert_eq!(
            f.ours("/data/a.mkv").as_deref(),
            Some("media/incoming/a.mkv")
        );
        assert_eq!(f.ours("/database"), None);
    }

    /// A stand-in that wants a login, then speaks version 4 (`pause`, no `stop`).
    fn fake() -> (String, std::sync::Arc<Mutex<Vec<String>>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let (mut head, mut len) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    let low = line.to_ascii_lowercase();
                    if let Some(v) = low.strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    head.push_str(&low);
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let body = String::from_utf8_lossy(&body).into_owned();
                let path = head.split(' ').nth(1).unwrap_or("").to_owned();
                let (code, set, text) = if path.ends_with("/auth/login") {
                    match body.contains("password=pw") {
                        true => (200, "Set-Cookie: SID=abc; path=/\r\n", "Ok."),
                        false => (200, "", "Fails."),
                    }
                } else if !head.contains("sid=abc") {
                    (403, "", "Forbidden")
                } else if path.ends_with("/info") {
                    (
                        200,
                        "",
                        r#"[{"hash":"aa","name":"x","progress":1,"state":"stalledUP","tags":"a, b"}]"#,
                    )
                } else if path.ends_with("/stop") {
                    (404, "", "")
                } else {
                    (200, "", "Ok.")
                };
                log.lock().unwrap().push(format!("{path} {body}"));
                let mut s = s;
                let _ = write!(
                    s,
                    "HTTP/1.1 {code} X\r\n{set}Content-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        (url, seen)
    }

    #[test]
    fn signs_in_lists_adds_and_pauses() {
        let (url, seen) = fake();
        let c = Client::new(Settings {
            url: format!("{url}/"),
            user: Some("me".into()),
            password: Some("pw".into()),
        });
        let t = c.list().unwrap();
        assert_eq!(
            (t[0].state(), t[0].tagged("b"), t[0].tagged("c")),
            (State::Seeding, true, false)
        );
        c.add(
            &Source::Link("magnet:?xt=urn:btih:x"),
            Some("/data"),
            "fileparty",
        )
        .unwrap();
        c.pause(&"a".repeat(40)).unwrap();
        assert!(c.pause("a|all").is_err(), "only a hash reaches qBittorrent");
        let s = seen.lock().unwrap().join("\n");
        assert!(
            s.contains("magnet:?xt=urn:btih:x") && s.contains("savepath"),
            "{s}"
        );
        assert!(s.contains("torrents/pause hashes=aaaa"), "{s}");
        assert_eq!(s.matches("auth/login").count(), 1, "one sign-in is enough");
        let bad = Client::new(Settings {
            url,
            user: Some("me".into()),
            password: Some("no".into()),
        });
        assert!(matches!(bad.list(), Err(QbitError::Login)));
    }
}
