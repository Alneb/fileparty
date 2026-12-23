//! The queue with the real tools against a small local server. Each test is skipped (and says
//! so) where aria2c or curl is not installed; CI installs both.

use std::io::{BufRead as _, BufReader, Read as _};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::*;

/// `/file` (ranges supported), `/slow` (1 MB in small steps), `/post` (echoes the body with a
/// file name), `/away` (redirects), `/no` (403).
fn server() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let here = base.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let here = here.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut s = s;
                let (mut head, mut len) = (String::new(), 0usize);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; len];
                let _ = r.read_exact(&mut body);
                let path = head.split(' ').nth(1).unwrap_or("");
                let data = vec![b'x'; 1 << 20];
                let from: usize = head
                    .to_ascii_lowercase()
                    .split("range: bytes=")
                    .nth(1)
                    .and_then(|v| v.split('-').next()?.parse().ok())
                    .unwrap_or(0);
                let _ = match path {
                    "/file" | "/slow" => {
                        let part = &data[from.min(data.len())..];
                        let (code, range) = match from {
                            0 => ("200 OK", String::new()),
                            f => (
                                "206 Partial Content",
                                format!(
                                    "Content-Range: bytes {f}-{}/{}\r\n",
                                    data.len() - 1,
                                    data.len()
                                ),
                            ),
                        };
                        let _ = write!(
                            s,
                            "HTTP/1.1 {code}\r\nAccept-Ranges: bytes\r\n{range}Content-Length: {}\r\nConnection: close\r\n\r\n",
                            part.len()
                        );
                        part.chunks(16 << 10).try_for_each(|c| {
                            if path == "/slow" {
                                std::thread::sleep(Duration::from_millis(100));
                            }
                            s.write_all(c)
                        })
                    }
                    "/post" => {
                        let _ = write!(
                            s,
                            "HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=\"re port.txt\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        s.write_all(&body)
                    }
                    "/away" => write!(
                        s,
                        "HTTP/1.1 302 Found\r\nLocation: {here}/file\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    ),
                    _ => write!(
                        s,
                        "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    ),
                };
            });
        }
    });
    base
}

struct Folder(PathBuf);

impl Folder {
    fn staging(&self, t: &Task) -> PathBuf {
        self.0.join(format!(".dl-{}", t.id))
    }
}

impl Target for Folder {
    fn open(&self, t: &Task) -> Result<File, String> {
        let d = self.staging(t);
        std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
        File::open(d).map_err(|e| e.to_string())
    }
    fn finish(&self, t: &Task, staged: &str, name: &str) -> Result<String, String> {
        std::fs::rename(self.staging(t).join(staged), self.0.join(name))
            .map_err(|e| e.to_string())?;
        Ok(name.to_owned())
    }
    fn discard(&self, t: &Task) {
        let _ = std::fs::remove_dir_all(self.staging(t));
    }
}

async fn queue(dir: &std::path::Path, any: bool) -> Option<Fetcher> {
    let tools = Tools::discover();
    if tools.aria2.is_none() || tools.curl.is_none() {
        eprintln!("skipped: aria2c and curl are needed");
        return None;
    }
    let set = Settings {
        tools,
        policy: Policy {
            any,
            ..Policy::default()
        },
        at_once: 2,
        max_size: None,
        state: Some(dir.join("queue.json")),
    };
    Some(
        Fetcher::start(set, Box::new(Folder(dir.to_owned())))
            .await
            .unwrap(),
    )
}

fn request(text: &str) -> Request {
    match parse(text).remove(0).unwrap() {
        Item::Http(r) => *r,
        Item::Torrent(_) => panic!("a torrent"),
    }
}

async fn until(f: &Fetcher, id: u64, what: impl Fn(&Task) -> bool) -> Task {
    let t0 = Instant::now();
    loop {
        let t = f.task(id).unwrap();
        if what(&t) {
            return t;
        }
        assert!(t0.elapsed() < Duration::from_secs(40), "stuck: {t:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn ended(t: &Task) -> bool {
    matches!(t.state, State::Done | State::Failed)
}

#[tokio::test(flavor = "multi_thread")]
async fn links_and_commands_arrive() {
    let d = tempfile::tempdir().unwrap();
    let Some(f) = queue(d.path(), true).await else {
        return;
    };
    let base = server();
    let a = f
        .add(Owner::default(), request(&format!("{base}/file")), "/in/")
        .unwrap();
    assert_eq!((a.engine, a.dir.as_str()), (Engine::Aria2, "in"));
    let b = f
        .add(
            Owner::default(),
            request(&format!(
                "curl {base}/post -H 'Cookie: a=b' --data-raw 'x=\"1\"'"
            )),
            "",
        )
        .unwrap();
    assert_eq!(b.engine, Engine::Curl);
    let c = f
        .add(
            Owner::default(),
            request(&format!("curl -b s=1 -o named.bin {base}/away")),
            "",
        )
        .unwrap();
    let a = until(&f, a.id, ended).await;
    assert_eq!(
        (a.state, a.file.as_deref()),
        (State::Done, Some("file")),
        "{a:?}"
    );
    assert_eq!(
        std::fs::metadata(d.path().join("file")).unwrap().len(),
        1 << 20
    );
    let b = until(&f, b.id, ended).await;
    assert_eq!(b.file.as_deref(), Some("re port.txt"), "{b:?}");
    assert!(
        b.req.headers.is_empty() && b.req.body.is_none(),
        "secrets are dropped when done"
    );
    assert_eq!(
        std::fs::read_to_string(d.path().join("re port.txt")).unwrap(),
        "x=\"1\""
    );
    let c = until(&f, c.id, ended).await;
    assert_eq!(c.file.as_deref(), Some("named.bin"), "{c:?}");
    assert_eq!(
        std::fs::metadata(d.path().join("named.bin")).unwrap().len(),
        1 << 20
    );
    let left: Vec<_> = std::fs::read_dir(d.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".dl-"))
        .collect();
    assert!(left.is_empty(), "staging folders are removed: {left:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn refusals_are_explained_and_private_addresses_stay_closed() {
    let d = tempfile::tempdir().unwrap();
    let Some(f) = queue(d.path(), false).await else {
        return;
    };
    let base = server();
    for text in [format!("{base}/file"), format!("curl -b a=b {base}/file")] {
        let t = f.add(Owner::default(), request(&text), "").unwrap();
        let t = until(&f, t.id, ended).await;
        assert_eq!(t.state, State::Failed);
        assert!(
            t.error.as_deref().unwrap().contains("private network"),
            "{t:?}"
        );
    }
    let Some(f) = queue(&d.path().join("."), true).await else {
        return;
    };
    for text in [format!("{base}/no"), format!("curl -b a=b {base}/no")] {
        let t = f.add(Owner::default(), request(&text), "").unwrap();
        let t = until(&f, t.id, ended).await;
        assert!(t.error.as_deref().unwrap().contains("HTTP 403"), "{t:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_resume_restart_and_remove() {
    let d = tempfile::tempdir().unwrap();
    let Some(f) = queue(d.path(), true).await else {
        return;
    };
    let base = server();
    for text in [
        format!("{base}/slow"),
        format!("curl -b a=b -o c.bin {base}/slow"),
    ] {
        let id = f.add(Owner::default(), request(&text), "").unwrap().id;
        until(&f, id, |t| t.progress.done > 100_000).await;
        // a new limit starts it again where it was
        assert!(f.limit(id, Some(50 << 20)));
        until(&f, id, |t| {
            t.state == State::Running && t.progress.done > 100_000
        })
        .await;
        assert!(f.pause(id));
        until(&f, id, |t| t.state == State::Paused).await;
        assert!(!f.pause(id));
        // a new server process finds the queue again
        let g = queue(d.path(), true).await.unwrap();
        assert_eq!(g.task(id).unwrap().state, State::Paused);
        assert!(g.resume(id));
        let t = until(&g, id, ended).await;
        assert_eq!(t.state, State::Done, "{t:?}");
        let len = std::fs::metadata(d.path().join(t.file.unwrap()))
            .unwrap()
            .len();
        assert_eq!(len, 1 << 20, "whole after a pause");
        assert!(g.remove(id).await);
        assert!(f.remove(id).await);
    }
    let id = f
        .add(Owner::default(), request(&format!("{base}/slow")), "")
        .unwrap()
        .id;
    until(&f, id, |t| t.progress.done > 0).await;
    assert!(f.remove(id).await);
    let p = f
        .add_paused(Owner::default(), request(&format!("{base}/file")), "")
        .unwrap();
    assert_eq!(f.task(p.id).unwrap().state, State::Paused);
    assert!(f.resume(p.id));
    let t = until(&f, p.id, ended).await;
    assert_eq!(t.state, State::Done, "{t:?}");
    assert!(!f.limit(p.id, None), "finished");
    let t0 = Instant::now();
    while f.task(id).is_some() || d.path().join(format!(".dl-{id}")).exists() {
        assert!(t0.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[test]
fn a_form_adds_to_a_link() {
    let mut r = request("https://example.org/a.bin");
    let x = Extras {
        referer: "https://example.org/".into(),
        headers: "X-One: 1\n\nuser-agent: me".into(),
        connections: Some(99),
        checksum: "AB".repeat(32),
        ..Extras::default()
    };
    x.apply(&mut r).unwrap();
    assert_eq!(r.headers.len(), 3);
    assert_eq!(r.connections, Some(16));
    assert_eq!(r.checksum, Some(format!("sha-256={}", "ab".repeat(32))));
    for bad in [
        Extras {
            cookie: "a=b\nX: y".into(),
            ..Extras::default()
        },
        Extras {
            headers: "no colon".into(),
            ..Extras::default()
        },
        Extras {
            headers: "a b: c".into(),
            ..Extras::default()
        },
        Extras {
            checksum: "zz".repeat(32),
            ..Extras::default()
        },
        Extras {
            user: "a:b".into(),
            ..Extras::default()
        },
        // curl, which a login needs, has no checksums
        Extras {
            user: "a".into(),
            checksum: "ab".repeat(16),
            ..Extras::default()
        },
    ] {
        assert!(bad.apply(&mut r.clone()).is_err(), "{bad:?}");
    }
}
