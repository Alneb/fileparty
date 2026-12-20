//! Phase 3 through the router: `POST ?srch` and index data in `?ls` (folder sizes, `.files`).

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

const PEER: &str = "127.0.0.1:5555";

struct T {
    _d: tempfile::TempDir,
    app: axum::Router,
    ix: fp_db::Indexer,
}

fn setup() -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for (f, data) in [
        ("pub/a.txt", "hello"),
        ("pub/music/x y.mp3", "0123456789"),
        ("pub/music/.dot.txt", "d"),
        ("priv/secret.txt", "s"),
    ] {
        std::fs::create_dir_all(p.join(f).parent().unwrap()).unwrap();
        std::fs::write(p.join(f), data).unwrap();
    }
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {r}/hist\n[accounts]\n  al: alpw\n  boss: bosspw\n\
         [/]\n  {r}/pub\n  accs:\n    r: *\n    A: boss\n\
         [/priv]\n  {r}/priv\n  accs:\n    A: boss\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let ix = fp_db::Indexer::start(&snap.vfs);
    assert!(ix.wait_idle(Duration::from_secs(20)), "{:?}", ix.status());
    T {
        _d: d,
        app: fp_http::router(fp_http::AppState::new(snap).with_indexer(ix.clone())),
        ix,
    }
}

async fn send(t: &T, req: Request<Body>) -> (StatusCode, serde_json::Value) {
    let mut req = req;
    req.extensions_mut()
        .insert(ConnectInfo(PEER.parse::<SocketAddr>().unwrap()));
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    let j = serde_json::from_slice(&b)
        .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&b).into()));
    (status, j)
}

async fn srch(t: &T, pw: Option<&str>, q: &str) -> (StatusCode, serde_json::Value) {
    let uri = match pw {
        Some(pw) => format!("/?srch&pw={pw}"),
        None => "/?srch".into(),
    };
    let body = serde_json::json!({ "q": q, "n": 100 }).to_string();
    let req = Request::post(uri)
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .body(Body::from(body))
        .unwrap();
    send(t, req).await
}

fn rps(j: &serde_json::Value) -> Vec<String> {
    j["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["rp"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn search_like_the_ui_sends_it() {
    let t = setup();
    // the Svelte UI's buildQuery + scope wrapper
    let (s, j) = srch(
        &t,
        None,
        r#"( path = "music" or path like "music/*" ) and ( name like "*x*" )"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{j}");
    assert_eq!(
        rps(&j),
        ["music/x%20y.mp3"],
        "rp is quotep'd, dotfiles hidden"
    );
    let h = &j["hits"][0];
    assert_eq!(h["sz"], 10);
    assert!(h["ts"].as_i64().unwrap() > 0 && h["tags"].is_object());
    assert_eq!(j["trunc"], false);
}

#[tokio::test]
async fn search_respects_permissions() {
    let t = setup();
    let (_, j) = srch(&t, None, "name like *.txt").await;
    assert_eq!(rps(&j), ["a.txt"]);
    let (_, j) = srch(&t, Some("bosspw"), "name like *.txt").await;
    assert_eq!(
        rps(&j),
        ["a.txt", "priv/secret.txt"],
        "admin reads /priv; dotfiles only with the dotsrch volflag (upstream default)"
    );
}

#[tokio::test]
async fn search_errors() {
    let t = setup();
    let (s, j) = srch(&t, None, "name like").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{j}");
    assert!(j["error"].as_str().unwrap().contains("expected"), "{j}");
    let req = Request::post("/?srch")
        .header("accept", "application/json")
        .body(Body::from("not json"))
        .unwrap();
    assert_eq!(send(&t, req).await.0, StatusCode::BAD_REQUEST);
    let big = "x".repeat(70_000);
    let req = Request::post("/?srch").body(Body::from(big)).unwrap();
    assert_eq!(send(&t, req).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    let req = Request::post("/").body(Body::empty()).unwrap();
    assert_eq!(send(&t, req).await.0, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn ls_has_folder_sizes_and_counts() {
    let t = setup();
    let req = Request::get("/?ls&pw=bosspw").body(Body::empty()).unwrap();
    let (s, j) = send(&t, req).await;
    assert_eq!(s, StatusCode::OK, "{j}");
    let dir = |n: &str| {
        j["dirs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["name"] == n)
            .cloned()
            .unwrap_or_else(|| panic!("{n} missing: {j}"))
    };
    let music = dir("music");
    assert_eq!(music["sz"], 11, "recursive, dotfiles included in totals");
    assert_eq!(music["tags"][".files"], 2);
    let priv_ = dir("priv");
    assert_eq!(priv_["sz"], 1, "a mount point shows its volume's totals");
    assert_eq!(priv_["tags"][".files"], 1);
    assert_eq!(j["taglist"], serde_json::json!([".files"]));
    t.ix.stop();
}

#[tokio::test]
async fn hist_folder_is_server_state() {
    // no `hist` configured: the index lives in <root>/.hist, which nobody may list or read
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.txt"), "a").unwrap();
    let cfg = format!(
        "[global]\n  e2ds\n[accounts]\n  boss: bosspw\n[/]\n  {}\n  accs:\n    A: boss\n",
        d.path().display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let ix = fp_db::Indexer::start(&snap.vfs);
    assert!(ix.wait_idle(Duration::from_secs(20)));
    assert!(d.path().join(".hist/fileparty-index.db").is_file());
    let t = T {
        _d: d,
        app: fp_http::router(fp_http::AppState::new(snap).with_indexer(ix.clone())),
        ix,
    };
    let req = Request::get("/?ls&dots&pw=bosspw")
        .body(Body::empty())
        .unwrap();
    let (_, j) = send(&t, req).await;
    assert_eq!(
        j["dirs"],
        serde_json::json!([]),
        "admin with `.` does not see .hist: {j}"
    );
    let req = Request::get("/.hist/fileparty-index.db?pw=bosspw")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&t, req).await.0, StatusCode::NOT_FOUND);
    let req = Request::get("/?zip&dots&pw=bosspw")
        .body(Body::empty())
        .unwrap();
    let resp = {
        let mut req = req;
        req.extensions_mut()
            .insert(ConnectInfo(PEER.parse::<SocketAddr>().unwrap()));
        t.app.clone().oneshot(req).await.unwrap()
    };
    let zip = resp.into_body().collect().await.unwrap().to_bytes();
    assert!(
        !zip.windows(5).any(|w| w == b".hist"),
        "archives skip the index folder too"
    );
    t.ix.stop();
}
