//! Phase 5 shares through the router: creating, using (read, upload, move, copy, delete, search),
//! drop-boxes, passwords, management, and the jail. Ports the intent of the downstream
//! `live_test.sh`, `escape_test.sh` and `symlink_test.sh` (copyparty-docker).

use std::net::SocketAddr;
use std::os::unix::fs::symlink;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

struct T {
    d: tempfile::TempDir,
    app: axum::Router,
    _ix: fp_db::Indexer,
}

/// `/` = root/: al `rwmd.`, bob `r`, boss admin (`shr-adm`). `docs/` is what gets shared; `top.txt`
/// and `outside/secret` must stay out of reach of every share.
fn setup() -> T {
    setup_at("/")
}

/// [`setup`] with root/ mounted at `mount` (`/pool`: no volume at `/`, as in deployments where every
/// volume is a disk pool).
fn setup_at(mount: &str) -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for dir in ["root/docs/sub", "outside"] {
        std::fs::create_dir_all(p.join(dir)).unwrap();
    }
    std::fs::write(p.join("root/top.txt"), "top").unwrap();
    std::fs::write(p.join("root/top two.txt"), "two").unwrap();
    std::fs::write(p.join("root/docs/a.txt"), "a").unwrap();
    std::fs::write(p.join("root/docs/b.txt"), "bb").unwrap();
    std::fs::write(p.join("root/docs/sub/c.txt"), "ccc").unwrap();
    std::fs::write(p.join("outside/secret"), "secret").unwrap();
    symlink(p.join("outside/secret"), p.join("root/docs/abs-out")).unwrap();
    symlink("../../outside/secret", p.join("root/docs/rel-out")).unwrap();
    symlink("../top.txt", p.join("root/docs/up-top")).unwrap();
    symlink("../../outside", p.join("root/docs/dir-out")).unwrap();
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {r}/hist\n  shr: /share\n  shr-adm: boss\n  shr-kmin: 3\n\
         [accounts]\n  al: alpw\n  bob: bobpw\n  boss: bosspw\n\
         [{mount}]\n  {r}/root\n  accs:\n    rwmd.: al\n    r: bob\n    A: boss\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let ix = fp_db::Indexer::start(&snap.vfs);
    assert!(ix.wait_idle(Duration::from_secs(20)));
    let db = fp_db::shares::ShareDb::open(&p.join("hist/fileparty-shares.db")).unwrap();
    let state = fp_http::AppState::new(snap)
        .with_indexer(ix.clone())
        .with_share_db(db)
        .unwrap();
    T {
        d,
        app: fp_http::router(state),
        _ix: ix,
    }
}

async fn send(t: &T, mut req: Request<Body>) -> Response {
    req.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()));
    t.app.clone().oneshot(req).await.unwrap()
}

async fn text(r: Response) -> String {
    String::from_utf8_lossy(&r.into_body().collect().await.unwrap().to_bytes()).into_owned()
}

async fn status_text(t: &T, req: Request<Body>) -> (StatusCode, String) {
    let r = send(t, req).await;
    (r.status(), text(r).await)
}

fn get(uri: &str) -> Request<Body> {
    Request::get(uri)
        .header(header::HOST, "files.example")
        .body(Body::empty())
        .unwrap()
}

fn post(uri: &str) -> Request<Body> {
    Request::post(uri)
        .header(header::HOST, "files.example")
        .body(Body::empty())
        .unwrap()
}

fn put(uri: &str, body: &'static str) -> Request<Body> {
    Request::put(uri)
        .header(header::HOST, "files.example")
        .header(header::CONTENT_LENGTH, body.len())
        .body(Body::from(body))
        .unwrap()
}

async fn create(t: &T, pw: &str, req: Value) -> (StatusCode, String) {
    let r = Request::post(format!("/?share&pw={pw}"))
        .header(header::HOST, "files.example")
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(req.to_string()))
        .unwrap();
    status_text(t, r).await
}

async fn ls(t: &T, uri: &str) -> (StatusCode, Vec<String>) {
    let r = send(t, get(uri)).await;
    let s = r.status();
    if s != StatusCode::OK {
        return (s, Vec::new());
    }
    let j: Value = serde_json::from_str(&text(r).await).unwrap();
    let mut names: Vec<String> = ["dirs", "files"]
        .iter()
        .flat_map(|k| j[*k].as_array().cloned().unwrap_or_default())
        .map(|e| e["href"].as_str().unwrap().trim_end_matches('/').to_owned())
        .collect();
    names.sort();
    (s, names)
}

fn exists(t: &T, rel: &str) -> bool {
    t.d.path().join(rel).symlink_metadata().is_ok()
}

fn denied(s: StatusCode) -> bool {
    [
        StatusCode::UNAUTHORIZED,
        StatusCode::FORBIDDEN,
        StatusCode::NOT_FOUND,
    ]
    .contains(&s)
}

/// Shares on a server with no volume at `/` (regression, 2026-11-24: GET decided "above every
/// volume" from the volume lookup alone, so every `/share/<key>/…` got the mount-point page's 404;
/// all 34 shares imported from copyparty on a staging server answered 404).
#[tokio::test]
async fn shares_work_without_a_root_volume() {
    let t = setup_at("/pool");
    let (s, body) = create(
        &t,
        "alpw",
        json!({"k": "pooled", "vp": ["/pool/docs/"], "perms": ["read", "get"]}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    assert_eq!(text(send(&t, get("/share/pooled/a.txt")).await).await, "a");
    assert_eq!(
        text(send(&t, get("/share/pooled/sub/c.txt")).await).await,
        "ccc"
    );
    let (s, names) = ls(&t, "/share/pooled/?ls").await;
    assert_eq!(s, StatusCode::OK);
    assert!(names.iter().any(|n| n.ends_with("a.txt")), "{names:?}");
    assert!(names.iter().any(|n| n.ends_with("sub")), "{names:?}");
    // still jailed: the pool's other files stay out of reach
    assert!(denied(
        send(&t, get("/share/pooled/../top.txt")).await.status()
    ));
    // an unknown key is still a 404
    assert_eq!(
        send(&t, get("/share/nope/a.txt")).await.status(),
        StatusCode::NOT_FOUND
    );
}

/// A shared folder's subfolders carry their size and file count, as a normal listing does
/// (regression, 2026-11-27: the index was looked up by the URL `/share/<key>/…`, which is no
/// volume path, so every folder of every share on a real server read 0 B; copyparty showed 326 GB).
#[tokio::test]
async fn a_share_listing_has_folder_sizes() {
    let t = setup_at("/pool");
    let (s, body) = create(
        &t,
        "alpw",
        json!({"k": "sized", "vp": ["/pool/docs/"], "perms": ["read", "get"]}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let r = send(&t, get("/share/sized/?ls")).await;
    assert_eq!(r.status(), StatusCode::OK);
    let j: Value = serde_json::from_str(&text(r).await).unwrap();
    let sub = j["dirs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| {
            d["href"]
                .as_str()
                .is_some_and(|h| h.trim_end_matches('/').ends_with("sub"))
        })
        .cloned()
        .unwrap_or_else(|| panic!("sub missing: {j}"));
    assert_eq!(sub["sz"], 3, "sub/c.txt is 3 bytes: {j}");
    assert_eq!(sub["tags"][".files"], 1, "{j}");
}

/// A single file at the volume root, with a space: the link names it once, quoted once
/// (regression: the stored name kept the leading `/`, and the URL was `box//top%2520two.txt`).
#[tokio::test]
async fn one_file_at_the_root_is_linked_and_served() {
    let t = setup();
    let (s, body) = create(
        &t,
        "alpw",
        json!({"k": "one", "vp": ["/top two.txt"], "perms": ["read", "get"]}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    assert_eq!(
        body,
        "created share: http://files.example/share/one/top%20two.txt\r\n"
    );
    assert_eq!(
        text(send(&t, get("/share/one/top%20two.txt")).await).await,
        "two"
    );
    // the share holds that file only, not its siblings
    assert!(denied(send(&t, get("/share/one/top.txt")).await.status()));
}

#[tokio::test]
async fn move_delete_copy_inside_a_share() {
    let t = setup();
    let (s, body) = create(
        &t,
        "alpw",
        json!({"k": "box", "vp": ["/docs/"], "perms": ["read", "write", "move", "delete"]}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    assert_eq!(body, "created share: http://files.example/share/box/\r\n");

    // anonymous, through the link: listing in share space, no symlink out of the share
    let (s, names) = ls(&t, "/share/box/?ls").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(names, ["a.txt", "b.txt", "sub"]);
    assert_eq!(
        text(send(&t, get("/share/box/sub/c.txt")).await).await,
        "ccc"
    );

    // upload: lands in docs/, reply in share space
    let r = send(&t, put("/share/box/up.txt", "up")).await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(
        r.headers()[header::LOCATION],
        "http://files.example/share/box/up.txt"
    );
    assert!(exists(&t, "root/docs/up.txt"));

    // file move, folder move (upstream: "mv: bug at …"), folder copy, delete
    let (s, b) = status_text(&t, post("/share/box/a.txt?move=/share/box/sub/a.txt")).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert!(exists(&t, "root/docs/sub/a.txt") && !exists(&t, "root/docs/a.txt"));
    let (s, b) = status_text(&t, post("/share/box/sub?move=/share/box/moved")).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert!(exists(&t, "root/docs/moved/c.txt"));
    let (s, b) = status_text(&t, post("/share/box/moved?copy=/share/box/copied")).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert!(exists(&t, "root/docs/copied/a.txt") && exists(&t, "root/docs/moved/a.txt"));
    let (s, b) = status_text(&t, post("/share/box/copied?delete")).await;
    assert_eq!(
        (s, b.as_str()),
        (StatusCode::OK, "deleted 2 files (and 1/1 folders)")
    );
    assert!(!exists(&t, "root/docs/copied"));

    // the share root itself cannot be moved or deleted
    let (s, _) = status_text(&t, post("/share/box?delete")).await;
    assert!(s.is_client_error() && exists(&t, "root/docs"));
    let (s, _) = status_text(&t, post("/share/box?move=/share/box/x")).await;
    assert!(s.is_client_error() && exists(&t, "root/docs"));

    // ?ups is management: refused through the share (session 008; tests/share_visit.rs)
    let (s, b) = status_text(&t, get("/share/box/?ups")).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");

    // search through the share: only the shared folder, in share space
    let r = Request::post("/share/box/?srch")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .body(Body::from(
            json!({"q": "name like *.txt", "n": 100}).to_string(),
        ))
        .unwrap();
    let r = send(&t, r).await;
    assert_eq!(r.status(), StatusCode::OK);
    let j: Value = serde_json::from_str(&text(r).await).unwrap();
    let mut rps: Vec<&str> = j["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["rp"].as_str().unwrap())
        .collect();
    rps.sort();
    assert!(
        !rps.is_empty() && rps.iter().all(|p| p.starts_with("share/box/")),
        "{rps:?}"
    );
    assert!(!rps.iter().any(|p| p.contains("top.txt")), "{rps:?}");
}

#[tokio::test]
async fn nothing_leaves_the_share() {
    let t = setup();
    create(
        &t,
        "alpw",
        json!({"k": "box", "vp": ["/docs/"], "perms": ["read", "write", "move", "delete"]}),
    )
    .await;
    // reads through symlinks out of the shared folder: into the volume, or out of it
    for p in ["abs-out", "rel-out", "up-top", "dir-out/secret"] {
        let s = send(&t, get(&format!("/share/box/{p}"))).await.status();
        assert!(s.is_client_error(), "{p}: {s}");
    }
    // copy through a symlink (upstream leaks it even with --xvol)
    for p in ["abs-out", "rel-out", "up-top"] {
        let (s, _) = status_text(
            &t,
            post(&format!("/share/box/{p}?copy=/share/box/stolen-{p}")),
        )
        .await;
        assert!(s.is_client_error() || s.is_server_error(), "{p}: {s}");
        assert!(
            !exists(&t, &format!("root/docs/stolen-{p}")),
            "{p} copied out"
        );
    }
    // move or copy out of the share; delete or rename things outside it
    for (uri, gone) in [
        ("/share/box/a.txt?move=/a.txt", "root/docs/a.txt"),
        ("/share/box/a.txt?copy=/a2.txt", "root/a2.txt"),
        ("/top.txt?delete", "root/top.txt"),
        (
            "/share/box/a.txt?move=/share/other/a.txt",
            "root/docs/a.txt",
        ),
    ] {
        let (s, _) = status_text(&t, post(uri)).await;
        assert!(denied(s) || s == StatusCode::BAD_REQUEST, "{uri}: {s}");
        let present = exists(&t, gone);
        assert_eq!(present, gone != "root/a2.txt", "{uri}");
    }
    // `..` never resolves
    for uri in ["/share/box/../top.txt", "/share/box/%2e%2e/top.txt"] {
        let (s, _) = status_text(&t, get(uri)).await;
        assert!(s.is_client_error(), "{uri}: {s}");
    }
    let (s, _) = status_text(&t, post("/share/box/a.txt?move=/share/box/../../x")).await;
    assert!(s.is_client_error() && exists(&t, "root/docs/a.txt"), "{s}");
    // deleting a symlink removes the link, never its target
    let (s, b) = status_text(&t, post("/share/box/abs-out?delete")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(!exists(&t, "root/docs/abs-out") && exists(&t, "outside/secret"));
    let (s, _) = status_text(&t, post("/share/box/dir-out?delete")).await;
    assert_eq!(s, StatusCode::OK);
    assert!(exists(&t, "outside/secret"));
    // the share prefix and unknown keys show nothing
    for uri in ["/share/?ls", "/share/nope/?ls", "/share/nope/a.txt"] {
        assert!(denied(send(&t, get(uri)).await.status()), "{uri}");
    }
}

#[tokio::test]
async fn drop_box_takes_uploads_and_shows_nothing() {
    let t = setup();
    let (s, b) = create(
        &t,
        "alpw",
        json!({"k": "drop", "vp": ["/docs/sub/"], "perms": ["write"]}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let r = send(&t, put("/share/drop/gift.txt", "gift")).await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(
        std::fs::read_to_string(t.d.path().join("root/docs/sub/gift.txt")).unwrap(),
        "gift"
    );
    // the same name again: kept, the new one renamed (never overwrites)
    let r = send(&t, put("/share/drop/gift.txt", "other")).await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(
        std::fs::read_to_string(t.d.path().join("root/docs/sub/gift.txt")).unwrap(),
        "gift"
    );
    // a write-only place lists as empty (the upload page), and serves nothing
    let (s, names) = ls(&t, "/share/drop/?ls").await;
    assert!(
        names.is_empty() && (s == StatusCode::OK || denied(s)),
        "{s} {names:?}"
    );
    for uri in ["/share/drop/gift.txt", "/share/drop/c.txt"] {
        assert!(denied(send(&t, get(uri)).await.status()), "{uri}");
    }
    for uri in [
        "/share/drop/gift.txt?delete",
        "/share/drop/gift.txt?move=/share/drop/g2.txt",
    ] {
        assert!(denied(send(&t, post(uri)).await.status()), "{uri}");
    }
}

#[tokio::test]
async fn passwords_and_management() {
    let t = setup();
    let (s, b) = create(
        &t,
        "alpw",
        json!({"k": "pwd", "vp": ["/docs/"], "perms": ["read"], "pw": "sesame", "exp": "60"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert!(denied(send(&t, get("/share/pwd/a.txt")).await.status()));
    assert_eq!(
        send(&t, get("/share/pwd/a.txt?pw=wrong")).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        text(send(&t, get("/share/pwd/a.txt?pw=sesame")).await).await,
        "a"
    );
    // the share password is nothing outside its share
    assert_eq!(
        send(&t, get("/?ls&pw=sesame")).await.status(),
        StatusCode::UNAUTHORIZED
    );

    // creation rules: only what the creator has; never anonymous; keys and selections checked
    let (s, b) = create(
        &t,
        "bobpw",
        json!({"vp": ["/docs/"], "perms": ["read", "write"]}),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert!(b.contains("perms you tried to grant"), "{b}");
    let r = Request::post("/?share")
        .body(Body::from(
            json!({"vp": ["/docs/"], "perms": ["read"]}).to_string(),
        ))
        .unwrap();
    assert_eq!(send(&t, r).await.status(), StatusCode::UNAUTHORIZED);
    for bad in [
        json!({"k": "pwd", "vp": ["/docs/"], "perms": ["read"]}),
        json!({"k": "no/slash", "vp": ["/docs/"], "perms": ["read"]}),
        json!({"vp": ["/docs/"], "perms": []}),
        json!({"vp": ["/docs/a.txt", "/top.txt"], "perms": ["read"]}),
        json!({"vp": ["/docs/nope.txt"], "perms": ["read"]}),
        json!({"vp": ["/share/pwd/"], "perms": ["read"]}),
    ] {
        let (s, b) = create(&t, "alpw", bad.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {b}");
    }
    // bob may share what he can read; without a key he gets a random one
    let (s, b) = create(
        &t,
        "bobpw",
        json!({"vp": ["/docs/a.txt", "/docs/b.txt"], "perms": ["read"]}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let bobs = b.trim().rsplit('/').nth(1).unwrap().to_owned();
    assert_eq!(bobs.len(), 16, "{b}");
    let (_, names) = ls(&t, &format!("/share/{bobs}/?ls")).await;
    assert_eq!(names, ["a.txt", "b.txt"]);

    // ?shares: own ones; everything for shr-adm
    let keys = |j: &Value| -> Vec<String> {
        j["shares"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["k"].as_str().unwrap().to_owned())
            .collect()
    };
    let (s, b) = status_text(&t, get("/?shares&pw=alpw")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let j: Value = serde_json::from_str(&b).unwrap();
    assert_eq!(keys(&j), ["pwd"]);
    assert_eq!(j["shares"][0]["pw"], true);
    assert_eq!(j["shares"][0]["url"], "http://files.example/share/pwd/");
    let j: Value =
        serde_json::from_str(&text(send(&t, get("/?shares&pw=bosspw")).await).await).unwrap();
    assert_eq!(keys(&j).len(), 2);
    assert_eq!(
        send(&t, get("/?shares")).await.status(),
        StatusCode::UNAUTHORIZED
    );

    // ?eshare: not someone else's; extend; expire; revive; delete
    let (s, _) = status_text(&t, post("/?eshare=rm&skey=pwd&pw=bobpw")).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, b) = status_text(&t, post("/?eshare=-120&skey=pwd&pw=alpw")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(
        denied(send(&t, get("/share/pwd/a.txt?pw=sesame")).await.status()),
        "expired"
    );
    let (s, _) = status_text(&t, post("/?eshare=30&skey=pwd&pw=bosspw")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        send(&t, get("/share/pwd/a.txt?pw=sesame")).await.status(),
        StatusCode::OK
    );
    let (s, _) = status_text(&t, post(&format!("/?eshare=rm&skey={bobs}&pw=bobpw"))).await;
    assert_eq!(s, StatusCode::OK);
    assert!(denied(
        send(&t, get(&format!("/share/{bobs}/a.txt")))
            .await
            .status()
    ));

    // persisted: a fresh database handle sees what is left
    let db = fp_db::shares::ShareDb::open(&t.d.path().join("hist/fileparty-shares.db")).unwrap();
    let left: Vec<String> = db
        .load()
        .unwrap()
        .iter()
        .map(|s| s.key.as_str().to_owned())
        .collect();
    assert_eq!(left, ["pwd"]);
}
