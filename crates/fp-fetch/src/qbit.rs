//! A client for qBittorrent's Web API (v2, qBittorrent 4.1 and newer): torrents go to a
//! qBittorrent that is already running, and show up in the same list as the other downloads.
//! Blocking: call it from the blocking pool.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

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

/// A number however it is written; anything else counts as 0, so that one odd value from some
/// version of qBittorrent does not cost the whole list.
fn whole<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<i64, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_i64()
        .or_else(|| v.as_f64().map(|f| f as i64))
        .unwrap_or(0))
}

fn real<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<f64, D::Error> {
    Ok(serde_json::Value::deserialize(d)?.as_f64().unwrap_or(0.0))
}

/// A torrent, as `/sync/maindata` lists it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Torrent {
    pub hash: String,
    pub name: String,
    #[serde(deserialize_with = "whole")]
    pub size: i64,
    #[serde(deserialize_with = "real")]
    pub progress: f64,
    #[serde(deserialize_with = "whole")]
    pub dlspeed: i64,
    #[serde(deserialize_with = "whole")]
    pub upspeed: i64,
    pub state: String,
    #[serde(deserialize_with = "whole")]
    pub eta: i64,
    #[serde(deserialize_with = "whole")]
    pub added_on: i64,
    #[serde(deserialize_with = "whole")]
    pub completion_on: i64,
    pub content_path: String,
    pub save_path: String,
    #[serde(deserialize_with = "whole")]
    pub num_seeds: i64,
    #[serde(deserialize_with = "whole")]
    pub num_leechs: i64,
    /// Everyone in the swarm, connected or not.
    #[serde(deserialize_with = "whole")]
    pub num_complete: i64,
    #[serde(deserialize_with = "whole")]
    pub num_incomplete: i64,
    #[serde(deserialize_with = "real")]
    pub ratio: f64,
    pub tags: String,
    pub category: String,
    /// The tracker that answered last.
    pub tracker: String,
    #[serde(deserialize_with = "whole")]
    pub downloaded: i64,
    #[serde(deserialize_with = "whole")]
    pub uploaded: i64,
    #[serde(deserialize_with = "whole")]
    pub amount_left: i64,
    /// Bytes a second; 0 or less: no limit.
    #[serde(deserialize_with = "whole")]
    pub dl_limit: i64,
    #[serde(deserialize_with = "whole")]
    pub up_limit: i64,
    /// -2: the global limit, -1: none.
    #[serde(deserialize_with = "real")]
    pub ratio_limit: f64,
    /// Copies of the whole torrent among the connected peers.
    #[serde(deserialize_with = "real")]
    pub availability: f64,
    /// Place in the queue, from 1; 0 when queueing is off.
    #[serde(deserialize_with = "whole")]
    pub priority: i64,
    pub seq_dl: bool,
    pub f_l_piece_prio: bool,
    pub force_start: bool,
    pub super_seeding: bool,
    pub auto_tmm: bool,
    #[serde(deserialize_with = "whole")]
    pub seeding_time: i64,
    #[serde(deserialize_with = "whole")]
    pub time_active: i64,
    #[serde(deserialize_with = "whole")]
    pub last_activity: i64,
}

/// qBittorrent's own numbers.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Server {
    #[serde(deserialize_with = "whole")]
    pub dl_info_speed: i64,
    #[serde(deserialize_with = "whole")]
    pub up_info_speed: i64,
    /// Bytes since it started, and ever.
    #[serde(deserialize_with = "whole")]
    pub dl_info_data: i64,
    #[serde(deserialize_with = "whole")]
    pub up_info_data: i64,
    #[serde(deserialize_with = "whole")]
    pub alltime_dl: i64,
    #[serde(deserialize_with = "whole")]
    pub alltime_ul: i64,
    /// 0: no limit.
    #[serde(deserialize_with = "whole")]
    pub dl_rate_limit: i64,
    #[serde(deserialize_with = "whole")]
    pub up_rate_limit: i64,
    pub use_alt_speed_limits: bool,
    #[serde(deserialize_with = "whole")]
    pub free_space_on_disk: i64,
    pub global_ratio: String,
    #[serde(deserialize_with = "whole")]
    pub dht_nodes: i64,
    #[serde(deserialize_with = "whole")]
    pub total_peer_connections: i64,
    /// `connected`, `firewalled` or `disconnected`.
    pub connection_status: String,
    pub queueing: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct MainData {
    torrents: BTreeMap<String, Torrent>,
    categories: BTreeMap<String, serde_json::Value>,
    tags: Vec<String>,
    server_state: Server,
}

/// Everything the page's list needs, from one call.
#[derive(Debug, Clone, Default)]
pub struct Overview {
    pub torrents: Vec<Torrent>,
    pub categories: Vec<String>,
    pub tags: Vec<String>,
    pub server: Server,
}

/// More about one torrent (`/torrents/properties`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Properties {
    pub comment: String,
    pub created_by: String,
    #[serde(deserialize_with = "whole")]
    pub creation_date: i64,
    #[serde(deserialize_with = "whole")]
    pub piece_size: i64,
    #[serde(deserialize_with = "whole")]
    pub pieces_num: i64,
    #[serde(deserialize_with = "whole")]
    pub pieces_have: i64,
    #[serde(deserialize_with = "whole")]
    pub nb_connections: i64,
    #[serde(deserialize_with = "whole")]
    pub nb_connections_limit: i64,
    #[serde(deserialize_with = "whole")]
    pub dl_speed_avg: i64,
    #[serde(deserialize_with = "whole")]
    pub up_speed_avg: i64,
    #[serde(deserialize_with = "whole")]
    pub total_wasted: i64,
    #[serde(deserialize_with = "whole")]
    pub total_downloaded_session: i64,
    #[serde(deserialize_with = "whole")]
    pub total_uploaded_session: i64,
    #[serde(deserialize_with = "whole")]
    pub time_elapsed: i64,
    #[serde(deserialize_with = "whole")]
    pub seeding_time: i64,
    #[serde(deserialize_with = "whole")]
    pub last_seen: i64,
    /// Seconds to the next announce.
    #[serde(deserialize_with = "whole")]
    pub reannounce: i64,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct File {
    /// Its place in the torrent; qBittorrent before 4.1.6 leaves it out.
    pub index: Option<i64>,
    pub name: String,
    #[serde(deserialize_with = "whole")]
    pub size: i64,
    #[serde(deserialize_with = "real")]
    pub progress: f64,
    /// 0: left out, 1: normal, 6: high, 7: highest.
    #[serde(deserialize_with = "whole")]
    pub priority: i64,
    #[serde(deserialize_with = "real")]
    pub availability: f64,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Tracker {
    pub url: String,
    /// 0 off, 1 not asked yet, 2 works, 3 asking, 4 does not work.
    #[serde(deserialize_with = "whole")]
    pub status: i64,
    #[serde(deserialize_with = "whole")]
    pub num_peers: i64,
    #[serde(deserialize_with = "whole")]
    pub num_seeds: i64,
    #[serde(deserialize_with = "whole")]
    pub num_leeches: i64,
    #[serde(deserialize_with = "whole")]
    pub num_downloaded: i64,
    pub msg: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Peer {
    pub ip: String,
    #[serde(deserialize_with = "whole")]
    pub port: i64,
    pub client: String,
    pub country: String,
    pub country_code: String,
    pub connection: String,
    pub flags: String,
    #[serde(deserialize_with = "real")]
    pub progress: f64,
    #[serde(deserialize_with = "whole")]
    pub dl_speed: i64,
    #[serde(deserialize_with = "whole")]
    pub up_speed: i64,
    #[serde(deserialize_with = "whole")]
    pub downloaded: i64,
    #[serde(deserialize_with = "whole")]
    pub uploaded: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Peers {
    peers: BTreeMap<String, Peer>,
}

/// One torrent, looked at closely.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Details {
    pub properties: Properties,
    pub files: Vec<File>,
    pub trackers: Vec<Tracker>,
    pub peers: Vec<Peer>,
}

/// How to add a torrent.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AddOptions {
    pub paused: bool,
    pub sequential: bool,
    pub first_last: bool,
    pub skip_check: bool,
    pub category: String,
    /// Bytes a second.
    pub dl_limit: Option<u64>,
    pub up_limit: Option<u64>,
    /// Separated by commas; checked by the caller.
    pub tags: String,
    pub rename: String,
    /// Stops there.
    pub ratio_limit: Option<f64>,
    /// Minutes of seeding, then it stops.
    pub seeding_time: Option<u32>,
    /// First in the queue.
    pub top: bool,
    pub layout: Layout,
    pub stop: StopAt,
}

/// The folder a torrent's files get.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    /// As qBittorrent is set.
    #[default]
    Default,
    /// As the torrent says.
    Original,
    /// Always one of its own.
    Folder,
    /// Never.
    Flat,
}

/// Where a new torrent waits for a word.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StopAt {
    #[default]
    Never,
    /// Once its files are known, so that some can be left out.
    Metadata,
    Checked,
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
            "missingFiles" if self.moved() => State::Done,
            "error" | "missingFiles" => State::Failed,
            _ if self.progress >= 1.0 => State::Done,
            _ => State::Queued,
        }
    }

    /// It finished once and its files are no longer where qBittorrent put them: someone moved
    /// them to their place.
    pub fn moved(&self) -> bool {
        self.state == "missingFiles" && (self.completion_on > 0 || self.progress >= 1.0)
    }

    pub fn tagged(&self, tag: &str) -> bool {
        self.tags.split(',').any(|t| t.trim() == tag)
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct ShareLimits {
    seeding_time_limit: i64,
    inactive_seeding_time_limit: i64,
}

impl Default for ShareLimits {
    fn default() -> ShareLimits {
        ShareLimits {
            seeding_time_limit: -2,
            inactive_seeding_time_limit: -2,
        }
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

    fn read<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        match self.call(path, None)? {
            (200, t) => serde_json::from_str(&t)
                .map_err(|e| QbitError::Refused(format!("{path}: an unexpected answer ({e})"))),
            (404, _) => Err(QbitError::Refused("no such torrent".into())),
            (s, _) => Err(QbitError::Refused(format!("HTTP {s}"))),
        }
    }

    /// Every torrent it has, and its own numbers.
    pub fn overview(&self) -> Result<Overview> {
        let m: MainData = self.read("sync/maindata?rid=0")?;
        Ok(Overview {
            torrents: m
                .torrents
                .into_iter()
                .map(|(hash, t)| Torrent { hash, ..t })
                .collect(),
            categories: m.categories.into_keys().collect(),
            tags: m.tags,
            server: m.server_state,
        })
    }

    pub fn details(&self, hash: &str) -> Result<Details> {
        only_hash(hash)?;
        let mut files: Vec<File> = self.read(&format!("torrents/files?hash={hash}"))?;
        for (i, f) in files.iter_mut().enumerate() {
            f.index.get_or_insert(i as i64);
        }
        let trackers: Vec<Tracker> = self.read(&format!("torrents/trackers?hash={hash}"))?;
        // qBittorrent answers 404 here for a torrent it has not started
        let peers = self
            .read::<Peers>(&format!("sync/torrentPeers?hash={hash}&rid=0"))
            .unwrap_or_default();
        Ok(Details {
            properties: self.read(&format!("torrents/properties?hash={hash}"))?,
            files,
            trackers,
            peers: peers.peers.into_values().collect(),
        })
    }

    /// Adds a torrent. `dir`: the folder to save in, as qBittorrent sees it (its default when
    /// `None`).
    pub fn add(
        &self,
        what: &Source<'_>,
        dir: Option<&str>,
        tag: &str,
        o: &AddOptions,
    ) -> Result<()> {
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
        if o.paused {
            // version 5 says stopped, version 4 paused
            m.text("stopped", "true");
            m.text("paused", "true");
        }
        for (k, on) in [
            ("sequentialDownload", o.sequential),
            ("firstLastPiecePrio", o.first_last),
            ("skip_checking", o.skip_check),
        ] {
            if on {
                m.text(k, "true");
            }
        }
        if !o.category.is_empty() {
            m.text("category", &o.category);
        }
        for (k, n) in [("dlLimit", o.dl_limit), ("upLimit", o.up_limit)] {
            if let Some(n) = n.filter(|n| *n > 0) {
                m.text(k, &n.to_string());
            }
        }
        if !o.rename.trim().is_empty() {
            m.text("rename", o.rename.trim());
        }
        if let Some(n) = o.ratio_limit.filter(|n| n.is_finite() && *n >= 0.0) {
            m.text("ratioLimit", &n.to_string());
        }
        if let Some(n) = o.seeding_time {
            m.text("seedingTimeLimit", &n.to_string());
        }
        if o.top {
            m.text("addToTopOfQueue", "true");
        }
        match o.layout {
            Layout::Default => {}
            Layout::Original => m.text("contentLayout", "Original"),
            Layout::Folder => m.text("contentLayout", "Subfolder"),
            Layout::Flat => m.text("contentLayout", "NoSubfolder"),
        }
        match o.stop {
            StopAt::Never => {}
            StopAt::Metadata => m.text("stopCondition", "MetadataReceived"),
            StopAt::Checked => m.text("stopCondition", "FilesChecked"),
        }
        let (ct, body) = m.finish();
        Client::done(self.call("torrents/add", Some((&ct, &body)))?)
    }

    fn form(&self, path: &str, fields: &[(&str, &str)]) -> Result<(u16, String)> {
        let form = fields
            .iter()
            .map(|(k, v)| {
                let v =
                    percent_encoding::utf8_percent_encode(v, percent_encoding::NON_ALPHANUMERIC);
                format!("{k}={v}")
            })
            .collect::<Vec<_>>()
            .join("&");
        self.call(
            path,
            Some(("application/x-www-form-urlencoded", form.as_bytes())),
        )
    }

    fn act(&self, what: &str, hash: &str, more: &[(&str, &str)]) -> Result<u16> {
        only_hash(hash)?;
        // these name the torrent in the singular
        let which = match what {
            "rename" | "filePrio" => "hash",
            _ => "hashes",
        };
        let mut fields = vec![(which, hash)];
        fields.extend(more);
        let r = self.form(&format!("torrents/{what}"), &fields)?;
        let s = r.0;
        if s != 404 {
            Client::done(r)?;
        }
        Ok(s)
    }

    /// qBittorrent 5 calls these stop and start, 4 pause and resume.
    pub fn pause(&self, hash: &str) -> Result<()> {
        if self.act("stop", hash, &[])? == 404 {
            self.act("pause", hash, &[])?;
        }
        Ok(())
    }

    pub fn resume(&self, hash: &str) -> Result<()> {
        if self.act("start", hash, &[])? == 404 {
            self.act("resume", hash, &[])?;
        }
        Ok(())
    }

    pub fn remove(&self, hash: &str, files: bool) -> Result<()> {
        let files = if files { "true" } else { "false" };
        self.act("delete", hash, &[("deleteFiles", files)])?;
        Ok(())
    }

    /// Its limits on seeding, in minutes; as qBittorrent's settings say (-2) when it does not
    /// tell.
    fn share_limits(&self, hash: &str) -> ShareLimits {
        self.read::<Vec<ShareLimits>>(&format!("torrents/info?hashes={hash}"))
            .ok()
            .and_then(|l| l.into_iter().next())
            .unwrap_or_default()
    }

    /// Everything else that changes one torrent.
    pub fn change(&self, hash: &str, c: &Change) -> Result<()> {
        let on = |b: bool| if b { "true" } else { "false" };
        let s = match c {
            Change::Recheck => self.act("recheck", hash, &[])?,
            Change::Reannounce => self.act("reannounce", hash, &[])?,
            Change::Queue(to) => {
                let what = match to {
                    Queue::Top => "topPrio",
                    Queue::Up => "increasePrio",
                    Queue::Down => "decreasePrio",
                    Queue::Bottom => "bottomPrio",
                };
                match self.act(what, hash, &[]) {
                    Err(QbitError::Refused(w)) if w.contains("already there") => {
                        return Err(QbitError::Refused(
                            "its queue is off (Options, BitTorrent, Torrent queueing)".into(),
                        ));
                    }
                    r => r?,
                }
            }
            Change::ToggleSequential => self.act("toggleSequentialDownload", hash, &[])?,
            Change::ToggleFirstLast => self.act("toggleFirstLastPiecePrio", hash, &[])?,
            Change::ForceStart(b) => self.act("setForceStart", hash, &[("value", on(*b))])?,
            Change::SuperSeeding(b) => self.act("setSuperSeeding", hash, &[("value", on(*b))])?,
            Change::DownLimit(n) => {
                self.act("setDownloadLimit", hash, &[("limit", &n.to_string())])?
            }
            Change::UpLimit(n) => self.act("setUploadLimit", hash, &[("limit", &n.to_string())])?,
            Change::RatioLimit(r) => {
                // -2: as qBittorrent's settings say
                let r = r.map_or("-2".to_owned(), |r| format!("{r:.2}"));
                // the call sets all three: the other two keep what they have
                let now = self.share_limits(hash);
                self.act(
                    "setShareLimits",
                    hash,
                    &[
                        ("ratioLimit", &r),
                        ("seedingTimeLimit", &now.seeding_time_limit.to_string()),
                        (
                            "inactiveSeedingTimeLimit",
                            &now.inactive_seeding_time_limit.to_string(),
                        ),
                    ],
                )?
            }
            Change::Category(c) => {
                if !c.is_empty() {
                    // 409: it is there already
                    self.form("torrents/createCategory", &[("category", c)])?;
                }
                self.act("setCategory", hash, &[("category", c)])?
            }
            Change::AddTags(t) => self.act("addTags", hash, &[("tags", t)])?,
            Change::RemoveTags(t) => self.act("removeTags", hash, &[("tags", t)])?,
            Change::Rename(n) => self.act("rename", hash, &[("name", n)])?,
            Change::Move(d) => self.act("setLocation", hash, &[("location", d)])?,
            Change::FilePriority(files, p) => {
                let ids = files
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join("|");
                self.act(
                    "filePrio",
                    hash,
                    &[("id", &ids), ("priority", &p.to_string())],
                )?
            }
            Change::OwnFolder => {
                self.act("setAutoManagement", hash, &[("enable", "false")])?;
                200
            }
        };
        if s == 404 {
            return Err(QbitError::Refused(
                "it does not know this torrent, or is too old for this".into(),
            ));
        }
        Ok(())
    }

    /// The limits for everything together, bytes a second (0: none).
    pub fn limits(&self, down: u64, up: u64) -> Result<()> {
        for (what, n) in [("setDownloadLimit", down), ("setUploadLimit", up)] {
            Client::done(self.form(&format!("transfer/{what}"), &[("limit", &n.to_string())])?)?;
        }
        Ok(())
    }

    /// The other, usually slower, set of limits on or off.
    pub fn toggle_slow(&self) -> Result<()> {
        Client::done(self.form("transfer/toggleSpeedLimitsMode", &[])?)
    }
}

/// From the page's address: only what a hash can be.
fn only_hash(hash: &str) -> Result<()> {
    if !(hash.len() == 40 || hash.len() == 64) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(QbitError::Refused("no such torrent".into()));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Queue {
    Top,
    Up,
    Down,
    Bottom,
}

/// A change to one torrent. Limits in bytes a second, 0 for none.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Recheck,
    Reannounce,
    Queue(Queue),
    ToggleSequential,
    ToggleFirstLast,
    ForceStart(bool),
    SuperSeeding(bool),
    DownLimit(u64),
    UpLimit(u64),
    /// `None`: as qBittorrent's settings say.
    RatioLimit(Option<f64>),
    /// Made when it is new; empty takes it away.
    Category(String),
    AddTags(String),
    RemoveTags(String),
    Rename(String),
    /// The folder as qBittorrent sees it.
    Move(String),
    FilePriority(Vec<u32>, u8),
    /// Its category no longer decides its folder.
    OwnFolder,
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
                } else if path.contains("/maindata") {
                    (
                        200,
                        "",
                        r#"{"rid":1,"full_update":true,"categories":{"film":{"name":"film","savePath":""}},"tags":["a"],"server_state":{"dl_info_speed":7,"global_ratio":"1.2"},"torrents":{"aa":{"name":"x","progress":1,"size":2.5,"ratio":null,"state":"stalledUP","tags":"a, b"}}}"#,
                    )
                } else if path.contains("/files?") {
                    (
                        200,
                        "",
                        r#"[{"name":"a","size":3,"progress":0.5,"priority":1}]"#,
                    )
                } else if path.contains("/trackers?") {
                    (200, "", r#"[{"url":"** [DHT] **","status":2,"tier":""}]"#)
                } else if path.contains("/torrentPeers?") {
                    (404, "", "")
                } else if path.contains("/info?hashes=") {
                    (200, "", r#"[{"seeding_time_limit":90}]"#)
                } else if path.contains("/properties?") {
                    (200, "", r#"{"pieces_num":9,"comment":"hi"}"#)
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
        let o = c.overview().unwrap();
        assert_eq!(
            (o.categories[0].as_str(), o.server.dl_info_speed),
            ("film", 7)
        );
        let t = o.torrents;
        assert_eq!((t[0].hash.as_str(), t[0].size), ("aa", 2));
        assert_eq!(
            (t[0].state(), t[0].tagged("b"), t[0].tagged("c")),
            (State::Seeding, true, false)
        );
        // moved to its place after it finished: done; lost half-way: failed
        let gone = |completion_on, progress| Torrent {
            state: "missingFiles".into(),
            completion_on,
            progress,
            ..t[0].clone()
        };
        assert_eq!(gone(1_700_000_000, 0.0).state(), State::Done);
        assert_eq!(gone(-1, 0.5).state(), State::Failed);
        c.add(
            &Source::Link("magnet:?xt=urn:btih:x"),
            Some("/data"),
            "fileparty",
            &AddOptions {
                sequential: true,
                category: "film".into(),
                rename: "Fine film".into(),
                ratio_limit: Some(1.5),
                layout: Layout::Flat,
                stop: StopAt::Metadata,
                ..AddOptions::default()
            },
        )
        .unwrap();
        let d = c.details(&"a".repeat(40)).unwrap();
        assert_eq!(
            (d.files[0].index, d.properties.pieces_num, d.peers.len()),
            (Some(0), 9, 0)
        );
        c.change(&"a".repeat(40), &Change::Rename("x & y=z".into()))
            .unwrap();
        c.change(&"a".repeat(40), &Change::FilePriority(vec![0, 2], 6))
            .unwrap();
        c.change(&"a".repeat(40), &Change::RatioLimit(Some(2.0)))
            .unwrap();
        c.pause(&"a".repeat(40)).unwrap();
        assert!(c.pause("a|all").is_err(), "only a hash reaches qBittorrent");
        let s = seen.lock().unwrap().join("\n");
        assert!(
            s.contains("magnet:?xt=urn:btih:x") && s.contains("savepath"),
            "{s}"
        );
        assert!(s.contains("torrents/pause hashes=aaaa"), "{s}");
        assert!(
            s.contains("ratioLimit=2%2E00&seedingTimeLimit=90&inactiveSeedingTimeLimit=%2D2"),
            "{s}"
        );
        for x in [
            "sequentialDownload",
            "Fine film",
            "1.5",
            "NoSubfolder",
            "MetadataReceived",
        ] {
            assert!(s.contains(x), "{x} {s}");
        }
        assert!(s.contains("name=x%20%26%20y%3Dz"), "{s}");
        assert!(s.contains("id=0%7C2&priority=6"), "{s}");
        assert_eq!(s.matches("auth/login").count(), 1, "one sign-in is enough");
        let bad = Client::new(Settings {
            url,
            user: Some("me".into()),
            password: Some("no".into()),
        });
        assert!(matches!(bad.overview(), Err(QbitError::Login)));
    }
}
