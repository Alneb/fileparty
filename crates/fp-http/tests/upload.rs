//! Phase 4 through the router: the up2k handshake and chunk POSTs, their refusals, and uploads
//! running beside a rescan (the design goal: indexing never blocks uploads).

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use fp_up2k::{ChunkHash, chunk_size};
use http_body_util::BodyExt;
use tower::ServiceExt;

struct T {
    d: tempfile::TempDir,
    app: axum::Router,
    ix: fp_db::Indexer,
}

fn setup(extra_files: usize) -> T {
    setup_with(extra_files, "")
}

/// `extra_cfg`: more config appended (e.g. another volume), with `{r}` = the temp dir.
fn setup_with(extra_files: usize, extra_cfg: &str) -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("pub")).unwrap();
    std::fs::create_dir_all(p.join("drop")).unwrap();
    // the root of the extra volume some tests add
    std::fs::create_dir_all(p.join("lim")).unwrap();
    for i in 0..extra_files {
        let dir = p.join(format!("drop/many/{}", i / 20));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{i}.txt")), i.to_string()).unwrap();
    }
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {r}/hist\n[accounts]\n  al: alpw\n\
         [/]\n  {r}/pub\n  accs:\n    r: *\n    rwmd: al\n\
         [/drop]\n  {r}/drop\n  accs:\n    w: *\n{extra}",
        r = p.display(),
        extra = extra_cfg.replace("{r}", &p.display().to_string()),
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let ix = fp_db::Indexer::start(&snap.vfs);
    assert!(ix.wait_idle(Duration::from_secs(60)), "{:?}", ix.status());
    T {
        d,
        app: fp_http::router(fp_http::AppState::new(snap).with_indexer(ix.clone())),
        ix,
    }
}

async fn send(t: &T, req: Request<Body>) -> (StatusCode, String) {
    let mut req = req;
    req.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()));
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let s = resp.status();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, String::from_utf8_lossy(&b).into_owned())
}

fn hashes(data: &[u8]) -> Vec<String> {
    data.chunks(chunk_size(data.len() as u64) as usize)
        .map(|c| ChunkHash::of(c).as_str().to_owned())
        .collect()
}

async fn handshake(
    t: &T,
    folder: &str,
    name: &str,
    data: &[u8],
) -> (StatusCode, serde_json::Value) {
    handshake_h(t, folder, name, data.len(), &hashes(data)).await
}

/// With the chunk hashes computed by the caller (SHA-512 is slow in debug builds; timed
/// sections must not include it).
async fn handshake_h(
    t: &T,
    folder: &str,
    name: &str,
    size: usize,
    hashes: &[String],
) -> (StatusCode, serde_json::Value) {
    let body = serde_json::json!({
        "name": name, "size": size, "lmod": 1_700_000_000, "hash": hashes
    });
    let req = Request::post(folder)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let (s, b) = send(t, req).await;
    (
        s,
        serde_json::from_str(&b).unwrap_or(serde_json::Value::String(b)),
    )
}

/// Send every needed chunk, one POST each; returns the statuses.
async fn upload(t: &T, reply: &serde_json::Value, data: &[u8], pw: &str) -> Vec<StatusCode> {
    upload_h(t, reply, data, &hashes(data), pw).await
}

async fn upload_h(
    t: &T,
    reply: &serde_json::Value,
    data: &[u8],
    all: &[String],
    pw: &str,
) -> Vec<StatusCode> {
    let cs = chunk_size(data.len() as u64) as usize;
    let mut out = Vec::new();
    for h in reply["hash"].as_array().unwrap() {
        let i = all.iter().position(|x| x == h.as_str().unwrap()).unwrap();
        let piece = data[i * cs..((i + 1) * cs).min(data.len())].to_vec();
        let purl = reply["purl"].as_str().unwrap();
        let req = Request::post(format!("{purl}{pw}"))
            .header("content-type", "application/octet-stream")
            .header("content-length", piece.len())
            .header("x-up2k-hash", h.as_str().unwrap())
            .header("x-up2k-wark", reply["wark"].as_str().unwrap())
            .body(Body::from(piece))
            .unwrap();
        out.push(send(t, req).await.0);
    }
    out
}

#[tokio::test]
async fn handshake_chunks_and_download() {
    let t = setup(0);
    let data: Vec<u8> = (0..3 << 20).map(|i| (i % 251) as u8).collect();
    let (s, r) = handshake(&t, "/new/sub/?pw=alpw", "f.bin", &data).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["purl"], "/new/sub/");
    assert_eq!(r["sprs"], true);
    assert_eq!(r["hash"].as_array().unwrap().len(), 3);
    assert!(
        upload(&t, &r, &data, "?pw=alpw")
            .await
            .iter()
            .all(|s| *s == StatusCode::OK)
    );
    let got = std::fs::read(t.d.path().join("pub/new/sub/f.bin")).unwrap();
    assert!(got == data);

    // the reply's lmod and wark are stable: the same handshake now says "nothing needed"
    let (_, r2) = handshake(&t, "/new/sub/?pw=alpw", "f.bin", &data).await;
    assert_eq!(r2["hash"], serde_json::json!([]));
    assert_eq!(r2["wark"], r["wark"]);
    t.ix.stop();
}

#[tokio::test]
async fn refusals() {
    let t = setup(0);
    // anonymous may only read /
    let (s, _) = handshake(&t, "/", "x", b"x").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // a bad name
    let (s, r) = handshake(&t, "/?pw=alpw", "a/b", b"x").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");
    // a chunk POST without the headers, or without a length
    let req = Request::post("/?pw=alpw")
        .header("x-up2k-hash", "x")
        .header("content-length", "1")
        .body(Body::from("x"))
        .unwrap();
    assert_eq!(send(&t, req).await.0, StatusCode::BAD_REQUEST);
    let (_, r) = handshake(&t, "/?pw=alpw", "y.bin", b"yyyy").await;
    let req = Request::post("/?pw=alpw")
        .header("x-up2k-hash", r["hash"][0].as_str().unwrap())
        .header("x-up2k-wark", r["wark"].as_str().unwrap())
        .body(Body::from("yyyy"))
        .unwrap();
    assert_eq!(send(&t, req).await.0, StatusCode::LENGTH_REQUIRED);
    // an existing name with replace=skip
    std::fs::write(t.d.path().join("pub/z.txt"), "z").unwrap();
    let body =
        serde_json::json!({"name": "z.txt", "size": 1, "hash": hashes(b"q"), "replace": "skip"});
    let req = Request::post("/?pw=alpw")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let (s, b) = send(&t, req).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(b.contains("a file with that name already exists"), "{b}");
    t.ix.stop();
}

#[tokio::test]
async fn write_only_readme_is_renamed() {
    let t = setup(0);
    let (s, r) = handshake(&t, "/drop/", "README.md", b"# hi").await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(
        r["name"], "_wo_README.md",
        "a write-only uploader cannot set the folder's readme"
    );
    t.ix.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn uploads_run_beside_a_rescan() {
    let t = setup(20_000);
    let data: Vec<u8> = (0..2 << 20).map(|i| (i % 241) as u8).collect();
    let hs = hashes(&data);
    t.ix.rescan_now();
    // wait until the scanner is really walking
    let t0 = Instant::now();
    while !t
        .ix
        .status()
        .values()
        .any(|s| s.state == fp_db::ScanState::Scanning)
    {
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "{:?}",
            t.ix.status()
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let scanning_at_start =
        t.ix.status()
            .values()
            .any(|s| s.state == fp_db::ScanState::Scanning);
    let t1 = Instant::now();
    // anonymous into the write-only volume being rescanned: no password hashing in the timing
    let (s, r) = handshake_h(&t, "/drop/up/", "during-scan.bin", data.len(), &hs).await;
    let hs_time = t1.elapsed();
    assert_eq!(s, StatusCode::OK, "{r}");
    assert!(
        upload_h(&t, &r, &data, &hs, "")
            .await
            .iter()
            .all(|s| *s == StatusCode::OK)
    );
    let total = t1.elapsed();
    let scanning =
        t.ix.status()
            .values()
            .any(|s| s.state == fp_db::ScanState::Scanning);
    eprintln!("handshake {hs_time:?}, whole upload {total:?}, scan still running: {scanning}");
    assert!(
        scanning_at_start,
        "the upload must overlap the scan, or this tests nothing"
    );
    assert!(
        hs_time < Duration::from_secs(1),
        "handshake took {hs_time:?}"
    );
    assert!(total < Duration::from_secs(2), "upload took {total:?}");

    // once the scan is done, the upload's row still carries its content hash
    assert!(t.ix.wait_idle(Duration::from_secs(60)));
    let db = rusqlite::Connection::open(
        std::fs::read_dir(t.d.path().join("hist"))
            .unwrap()
            .flatten()
            .map(|e| e.path().join("fileparty-index.db"))
            .find(|p| {
                rusqlite::Connection::open(p)
                    .and_then(|c| {
                        c.query_row(
                            "SELECT count(*) FROM files WHERE name = 'during-scan.bin'",
                            [],
                            |r| r.get::<_, i64>(0),
                        )
                    })
                    .is_ok_and(|n| n == 1)
            })
            .expect("an index with the upload"),
    )
    .unwrap();
    let hash: Option<String> = db
        .query_row(
            "SELECT hash FROM files WHERE name = 'during-scan.bin'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        hash.as_deref(),
        r["wark"].as_str(),
        "the scan kept the upload's hash"
    );
    t.ix.stop();
}

/// The control panel's admin table: per-volume indexer state for volumes the account
/// administers, the queue counters; nothing of it for others.
#[tokio::test]
async fn control_panel_shows_index_state_to_admins() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for sub in ["pub", "adm", "other"] {
        std::fs::create_dir_all(p.join(sub)).unwrap();
    }
    std::fs::write(p.join("adm/a.txt"), "a").unwrap();
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {r}/hist\n[accounts]\n  al: alpw\n\
         [/]\n  {r}/pub\n  accs:\n    r: *\n\
         [/adm]\n  {r}/adm\n  accs:\n    A: al\n\
         [/other]\n  {r}/other\n  accs:\n    r: al\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let ix = fp_db::Indexer::start(&snap.vfs);
    assert!(ix.wait_idle(Duration::from_secs(60)), "{:?}", ix.status());
    let t = T {
        d,
        app: fp_http::router(fp_http::AppState::new(snap).with_indexer(ix.clone())),
        ix,
    };
    let page = |pw: &'static str| {
        let mut b = Request::get("/?h&j");
        if !pw.is_empty() {
            b = b.header("pw", pw);
        }
        b.body(Body::empty()).unwrap()
    };
    let (s, body) = send(&t, page("alpw")).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let j: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(j["admin"], true);
    // the administered volume has a row with its state; the merely readable one does not
    let vols = j["vols"].as_array().unwrap();
    assert_eq!(vols.len(), 1, "{j}");
    assert_eq!(
        (&vols[0]["vp"], &vols[0]["status"]),
        (
            &serde_json::json!("/adm/"),
            &serde_json::json!("online, idle")
        ),
        "{j}"
    );
    // fileparty's detail for its own app: the indexer's view of the volume
    assert_eq!(vols[0]["ix"]["state"], "idle", "{j}");
    assert_eq!(vols[0]["ix"]["files"], 1, "{j}");
    assert_eq!(j["stats"][0], serde_json::json!(["scanning", "no"]));
    let (_, anon) = send(&t, page("")).await;
    let anon: serde_json::Value = serde_json::from_str(&anon).unwrap();
    assert_eq!(anon["admin"], false);
    t.ix.stop();
}

/// The opt-in upload limits through the router: `sz` refuses with 400, `maxn` with 429 (the
/// texts are upstream's; up2k.js and u2c show them).
#[tokio::test]
async fn upload_limits_answer_with_upstream_statuses() {
    let t = setup_with(
        0,
        "[/lim]\n  {r}/lim\n  accs:\n    w: *\n  flags:\n    sz: 0-10\n    maxn: 2,600\n",
    );
    let put = |name: &str, body: &'static str| {
        Request::put(format!("/lim/{name}"))
            .header("content-length", body.len())
            .body(Body::from(body))
            .unwrap()
    };
    let (s, b) = send(&t, put("big.txt", "eleven byte")).await;
    assert_eq!((s, b.trim()), (StatusCode::BAD_REQUEST, "file too big"));
    // refused before counting; two fit the window, the third does not
    for n in ["a.txt", "b.txt"] {
        let (s, b) = send(&t, put(n, "ok")).await;
        assert!(s.is_success(), "{s} {b}");
    }
    let (s, b) = send(&t, put("c.txt", "ok")).await;
    assert_eq!(
        (s, b.trim()),
        (StatusCode::TOO_MANY_REQUESTS, "too many uploads")
    );
    assert!(!t.d.path().join("lim/c.txt").exists());
}
