//! Downloads by the server itself: someone pastes a link, a magnet link or a `curl` command, and
//! the file arrives in a folder of theirs. aria2 fetches plain links, curl the requests aria2
//! cannot make, qBittorrent the torrents (docs/DOWNLOADS.md).
//!
//! This crate holds the queue and the tools. Where a file may go and how it gets its place is
//! the server's business ([`Target`]).

pub mod guard;
pub mod input;
pub mod name;
pub mod qbit;
pub mod tool;

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};

pub use guard::{Guard, Policy};
pub use input::{Extras, Item, Refused, Request, parse};
pub use tool::Tools;

/// The queue's file in the state folder.
pub const STATE_NAME: &str = "fileparty-fetch.json";
/// Finished downloads kept in the list; older ones leave it (their files stay).
const KEEP_FINISHED: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Aria2,
    Curl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Queued,
    Running,
    Paused,
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub done: u64,
    pub total: Option<u64>,
    /// Bytes per second.
    #[serde(skip)]
    pub speed: u64,
}

/// Who asked for a download, as kept with it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owner {
    pub user: String,
    #[serde(default)]
    pub groups: Vec<String>,
    #[serde(default)]
    pub ip: String,
}

/// One download. Holds the request with its headers: never sent to a browser as it is.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: u64,
    pub owner: Owner,
    pub req: Request,
    pub engine: Engine,
    /// The folder it goes to (a vpath without outer slashes).
    pub dir: String,
    pub state: State,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub progress: Progress,
    pub added: i64,
    #[serde(default)]
    pub finished: Option<i64>,
    /// The finished file's name in `dir`.
    #[serde(default)]
    pub file: Option<String>,
}

impl Task {
    /// What to call it before its file has a name.
    pub fn title(&self) -> String {
        self.file
            .clone()
            .or_else(|| self.req.name.clone())
            .unwrap_or_else(|| name::from_url(&self.req.url))
    }
}

/// The server's side: folders, permissions, names. Called on the blocking pool.
pub trait Target: Send + Sync + 'static {
    /// The download's staging folder inside its target folder, made if missing. Checks that
    /// the owner may (still) write there.
    fn open(&self, t: &Task) -> Result<File, String>;
    /// Gives the finished file its place; returns the name it got.
    fn finish(&self, t: &Task, staged: &str, name: &str) -> Result<String, String>;
    /// Removes the staging folder and what is in it.
    fn discard(&self, t: &Task);
}

#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub tools: Tools,
    pub policy: Policy,
    /// Downloads at the same time.
    pub at_once: usize,
    /// Largest file, in bytes.
    pub max_size: Option<u64>,
    /// Where the queue is kept; `None` = lost at a restart.
    pub state: Option<PathBuf>,
}

#[derive(Default)]
struct Inner {
    tasks: BTreeMap<u64, Task>,
    next: u64,
    /// The running ones' stop switches.
    running: HashMap<u64, watch::Sender<bool>>,
    /// What a running download becomes once its tool has stopped.
    after: HashMap<u64, After>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    Paused,
    /// Started again at once, with what was changed.
    Again,
    Removed,
}

/// The queue. Cheap to clone.
#[derive(Clone)]
pub struct Fetcher(Arc<Shared>);

struct Shared {
    set: Settings,
    target: Box<dyn Target>,
    guard: Guard,
    inner: Mutex<Inner>,
    wake: Notify,
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    next: u64,
    tasks: Vec<Task>,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl Fetcher {
    /// Loads the queue and starts working on it. Inside the runtime.
    pub async fn start(set: Settings, target: Box<dyn Target>) -> std::io::Result<Fetcher> {
        let saved: Saved = match set.state.as_ref().map(std::fs::read) {
            Some(Ok(b)) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                tracing::warn!("the download queue cannot be read, starting an empty one: {e}");
                Saved::default()
            }),
            _ => Saved::default(),
        };
        let mut tasks = saved.tasks;
        for t in &mut tasks {
            if t.state == State::Running {
                t.state = State::Queued; // goes on where it was
            }
        }
        let guard = Guard::start(set.policy.clone()).await?;
        let f = Fetcher(Arc::new(Shared {
            set,
            target,
            guard,
            inner: Mutex::new(Inner {
                next: tasks
                    .iter()
                    .map(|t| t.id)
                    .max()
                    .unwrap_or(0)
                    .max(saved.next),
                tasks: tasks.into_iter().map(|t| (t.id, t)).collect(),
                ..Inner::default()
            }),
            wake: Notify::new(),
        }));
        let me = f.clone();
        tokio::spawn(async move {
            loop {
                me.start_queued();
                me.0.wake.notified().await;
            }
        });
        Ok(f)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn tools(&self) -> &Tools {
        &self.0.set.tools
    }

    pub fn policy(&self) -> &Policy {
        &self.0.set.policy
    }

    /// Every download, newest first.
    pub fn tasks(&self) -> Vec<Task> {
        self.lock().tasks.values().rev().cloned().collect()
    }

    pub fn task(&self, id: u64) -> Option<Task> {
        self.lock().tasks.get(&id).cloned()
    }

    /// Puts a request in the queue.
    pub fn add(&self, owner: Owner, req: Request, dir: &str) -> Result<Task, String> {
        self.add_as(owner, req, dir, State::Queued)
    }

    /// `add`, but it waits for `resume`.
    pub fn add_paused(&self, owner: Owner, req: Request, dir: &str) -> Result<Task, String> {
        self.add_as(owner, req, dir, State::Paused)
    }

    fn add_as(&self, owner: Owner, req: Request, dir: &str, state: State) -> Result<Task, String> {
        let engine = self.0.set.tools.pick(&req)?;
        let mut i = self.lock();
        i.next += 1;
        let t = Task {
            id: i.next,
            owner,
            req,
            engine,
            dir: dir.trim_matches('/').to_owned(),
            state,
            error: None,
            progress: Progress::default(),
            added: now(),
            finished: None,
            file: None,
        };
        i.tasks.insert(t.id, t.clone());
        self.save(&i);
        drop(i);
        self.0.wake.notify_one();
        Ok(t)
    }

    /// Stops it, keeping what was received. `false`: nothing to pause.
    pub fn pause(&self, id: u64) -> bool {
        let mut i = self.lock();
        let Some(state) = i.tasks.get(&id).map(|t| t.state) else {
            return false;
        };
        match state {
            State::Queued => {
                if let Some(t) = i.tasks.get_mut(&id) {
                    t.state = State::Paused;
                }
            }
            State::Running => {
                if i.after.get(&id) != Some(&After::Removed) {
                    i.after.insert(id, After::Paused);
                }
                if let Some(s) = i.running.get(&id) {
                    let _ = s.send(true);
                }
            }
            _ => return false,
        }
        self.save(&i);
        true
    }

    /// Bytes a second at most; `None` for no limit. The tools read it when they start, so a running
    /// one is stopped and goes on where it was. `false`: it is finished, or not there.
    pub fn limit(&self, id: u64, limit: Option<u64>) -> bool {
        let mut i = self.lock();
        let Some(t) = i.tasks.get_mut(&id).filter(|t| t.state != State::Done) else {
            return false;
        };
        if t.req.limit == limit {
            return true;
        }
        t.req.limit = limit;
        if t.state == State::Running {
            i.after.entry(id).or_insert(After::Again);
            if let Some(s) = i.running.get(&id) {
                let _ = s.send(true);
            }
        }
        self.save(&i);
        true
    }

    /// Goes on with a paused or failed one. `false`: nothing to resume.
    pub fn resume(&self, id: u64) -> bool {
        let mut i = self.lock();
        let Some(t) = i.tasks.get_mut(&id) else {
            return false;
        };
        if !matches!(t.state, State::Paused | State::Failed) {
            return false;
        }
        t.state = State::Queued;
        t.error = None;
        self.save(&i);
        drop(i);
        self.0.wake.notify_one();
        true
    }

    /// Takes it off the list. An unfinished one is stopped and what it received deleted; a
    /// finished one's file stays.
    pub async fn remove(&self, id: u64) -> bool {
        let gone = {
            let mut i = self.lock();
            match i.tasks.get(&id).map(|t| t.state) {
                None => return false,
                Some(State::Running) => {
                    i.after.insert(id, After::Removed);
                    if let Some(s) = i.running.get(&id) {
                        let _ = s.send(true);
                    }
                    return true;
                }
                Some(_) => {}
            }
            let t = i.tasks.remove(&id);
            self.save(&i);
            t
        };
        if let Some(t) = gone.filter(|t| t.state != State::Done) {
            self.discard(t).await;
        }
        true
    }

    async fn discard(&self, t: Task) {
        let me = self.clone();
        let _ = tokio::task::spawn_blocking(move || me.0.target.discard(&t)).await;
    }

    fn save(&self, i: &Inner) {
        let Some(path) = &self.0.set.state else {
            return;
        };
        let s = Saved {
            next: i.next,
            tasks: i.tasks.values().cloned().collect(),
        };
        let write = || -> std::io::Result<()> {
            let tmp = path.with_extension("tmp");
            // requests hold cookies and logins
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(&serde_json::to_vec(&s)?)?;
            f.sync_all()?;
            std::fs::rename(&tmp, path)
        };
        if let Err(e) = write() {
            tracing::error!("cannot save the download queue: {e}");
        }
    }

    fn start_queued(&self) {
        let mut i = self.lock();
        while i.running.len() < self.0.set.at_once.max(1) {
            let Some(id) = i
                .tasks
                .values()
                .find(|t| t.state == State::Queued)
                .map(|t| t.id)
            else {
                break;
            };
            let (tx, rx) = watch::channel(false);
            i.running.insert(id, tx);
            if let Some(t) = i.tasks.get_mut(&id) {
                t.state = State::Running;
                let (me, t) = (self.clone(), t.clone());
                tokio::spawn(async move { me.work(t, rx).await });
            }
        }
    }

    async fn work(&self, t: Task, stopped: watch::Receiver<bool>) {
        let id = t.id;
        let end = self.download(&t, stopped).await;
        let removed = {
            let mut i = self.lock();
            i.running.remove(&id);
            let after = i.after.remove(&id);
            let removed = after == Some(After::Removed);
            if let Some(x) = i.tasks.get_mut(&id) {
                x.progress.speed = 0;
                match end {
                    Ok(Some(file)) => {
                        tracing::info!(
                            user = t.owner.user,
                            "downloaded {} to /{}/{file}",
                            t.req.shown_url(),
                            t.dir
                        );
                        x.state = State::Done;
                        x.finished = Some(now());
                        x.file = Some(file);
                        // done with them: they may hold a login
                        x.req.headers.clear();
                        x.req.user = None;
                        x.req.body = None;
                        x.req.form.clear();
                        x.req.url = x.req.shown_url();
                    }
                    Ok(None) if after == Some(After::Again) => x.state = State::Queued,
                    Ok(None) => x.state = State::Paused,
                    Err(e) => {
                        tracing::info!(
                            user = t.owner.user,
                            "download failed: {}: {e}",
                            t.req.shown_url()
                        );
                        x.state = State::Failed;
                        x.error = Some(e);
                    }
                }
            }
            let done = i.tasks.get(&id).is_some_and(|x| x.state == State::Done);
            if removed {
                i.tasks.remove(&id);
            }
            let old: Vec<u64> = i
                .tasks
                .values()
                .rev()
                .filter(|t| t.state == State::Done)
                .skip(KEEP_FINISHED)
                .map(|t| t.id)
                .collect();
            for o in old {
                i.tasks.remove(&o);
            }
            self.save(&i);
            removed && !done
        };
        if removed {
            self.discard(t).await;
        }
        self.0.wake.notify_one();
    }

    /// `Ok(None)`: stopped by us.
    async fn download(
        &self,
        t: &Task,
        stopped: watch::Receiver<bool>,
    ) -> Result<Option<String>, String> {
        let (me, t2) = (self.clone(), t.clone());
        let dir = tokio::task::spawn_blocking(move || me.0.target.open(&t2))
            .await
            .map_err(|e| e.to_string())??;
        let run = tool::Run {
            id: &format!("t{}", t.id),
            tools: &self.0.set.tools,
            guard: &self.0.guard,
            engine: t.engine,
            req: &t.req,
            dir: &dir,
            max_size: self.0.set.max_size,
        };
        let on = |p: Progress| {
            if let Some(x) = self.lock().tasks.get_mut(&t.id) {
                x.progress = p;
            }
        };
        match tool::run(run, stopped, on).await {
            tool::End::Stopped => Ok(None),
            tool::End::Failed(e) => Err(e),
            tool::End::Done { staged, name } => {
                let (me, t2) = (self.clone(), t.clone());
                tokio::task::spawn_blocking(move || {
                    let r = me.0.target.finish(&t2, &staged, &name);
                    if r.is_ok() {
                        me.0.target.discard(&t2);
                    }
                    r
                })
                .await
                .map_err(|e| e.to_string())?
                .map(Some)
            }
        }
    }
}

#[cfg(test)]
mod tests;
