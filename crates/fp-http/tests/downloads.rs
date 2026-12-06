//! The active-downloads registry (`/?dls`, the control panel's table): what is tracked, who sees
//! which paths and names, and that a row disappears with its body (finished or abandoned). Also
//! the control panel's other in-flight table, unfinished uploads.

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, Response, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

const PROXY: &str = "10.89.2.1:5555";
const ALICE: &[(&str, &str)] = &[("remote-user", "alice"), ("remote-groups", "user")];
const BOSS: &[(&str, &str)] = &[("remote-user", "boss"), ("remote-groups", "user|admin")];
const BIG: usize = 6 * 1024 * 1024;

struct T {
    _d: tempfile::TempDir,
    app: axum::Router,
}

fn setup(extra_global: &str) -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for sub in ["root/sub", "root/a & b", "priv"] {
        std::fs::create_dir_all(p.join(sub)).unwrap();
    }
    std::fs::write(p.join("root/sub/big <1>.bin"), vec![7u8; BIG]).unwrap();
    std::fs::write(p.join("root/small.txt"), "tiny").unwrap();
    std::fs::write(p.join("priv/secret.bin"), vec![1u8; BIG]).unwrap();
    let cfg = format!(
        "[global]\n  xff-src: 10.89.2.1/32\n  idp-h-usr: Remote-User\n  idp-h-grp: Remote-Groups\n{extra_global}\
         [/]\n  {r}/root\n  accs:\n    rwmd: @user\n    A: @admin\n\
         [/priv]\n  {r}/priv\n  accs:\n    A: @admin\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    T {
        _d: d,
        app: fp_http::router(fp_http::AppState::new(snap)),
    }
}

async fn start(t: &T, method: Method, uri: &str, hdrs: &[(&str, &str)]) -> Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in hdrs {
        b = b.header(*k, *v);
    }
    let mut req = b.body(Body::empty()).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(PROXY.parse::<SocketAddr>().unwrap()));
    t.app.clone().oneshot(req).await.unwrap()
}

/// Start a download and pull its first chunk, so it counts bytes but is still in flight.
async fn begin(t: &T, uri: &str, hdrs: &[(&str, &str)]) -> Body {
    let resp = start(t, Method::GET, uri, hdrs).await;
    assert_eq!(resp.status(), StatusCode::OK, "{uri}");
    let mut body = resp.into_body();
    let first = body.frame().await.unwrap().unwrap();
    assert!(first.data_ref().is_some_and(|d| !d.is_empty()));
    body
}

async fn text(t: &T, uri: &str, hdrs: &[(&str, &str)]) -> String {
    let resp = start(t, Method::GET, uri, hdrs).await;
    assert_eq!(resp.status(), StatusCode::OK, "{uri}");
    String::from_utf8(
        resp.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

async fn dls(t: &T, hdrs: &[(&str, &str)]) -> Vec<serde_json::Value> {
    serde_json::from_str(&text(t, "/?dls", hdrs).await).unwrap()
}

fn paths(rows: &[serde_json::Value]) -> Vec<&str> {
    rows.iter().map(|r| r["path"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn downloads_are_listed_per_viewer_and_vanish_with_their_body() {
    let t = setup("");
    let a = begin(&t, "/sub/big%20%3C1%3E.bin", ALICE).await;
    let b = begin(&t, "/priv/secret.bin", BOSS).await;
    let z = begin(&t, "/sub/?zip", ALICE).await;
    // not listed: small files, HEAD
    text(&t, "/small.txt", ALICE).await;
    let head = start(&t, Method::HEAD, "/sub/big%20%3C1%3E.bin", ALICE).await;
    assert_eq!(head.status(), StatusCode::OK);

    // alice: her paths, not boss's; nobody's names (she administers nothing)
    let rows = dls(&t, ALICE).await;
    assert_eq!(paths(&rows), ["sub/big <1>.bin", "", "sub :zip"]);
    assert!(rows.iter().all(|r| r["uname"] == "" && r["conn"] == ""));
    assert_eq!(rows[0]["size"], BIG as u64);
    assert_eq!(rows[2]["size"], 0, "archives have no known size");
    assert!(rows[0]["sent"].as_u64().unwrap() > 0);

    // the admin: everything, with who downloads
    let rows = dls(&t, BOSS).await;
    assert_eq!(
        paths(&rows),
        ["sub/big <1>.bin", "priv/secret.bin", "sub :zip"]
    );
    let who: Vec<&str> = rows.iter().map(|r| r["uname"].as_str().unwrap()).collect();
    assert_eq!(who, ["alice", "boss", "alice"]);

    // anonymous: may read nothing, so every path is hidden
    assert_eq!(paths(&dls(&t, &[]).await), ["", "", ""]);

    // the control panel's JSON lists them (raw names; a row alice may not see has no name)
    let j: serde_json::Value =
        serde_json::from_str(&text(&t, "/?h&j", &[ALICE[0], ALICE[1]]).await).unwrap();
    let files: Vec<&str> = j["dls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["file"].as_str().unwrap())
        .collect();
    assert!(files.contains(&"big <1>.bin"), "{files:?}");
    assert!(files.contains(&""), "{files:?}");

    // a finished download and an abandoned one both leave the table
    let _ = a.collect().await.unwrap();
    drop(b);
    assert_eq!(paths(&dls(&t, BOSS).await), ["sub :zip"]);
    drop(z);
    assert!(dls(&t, BOSS).await.is_empty());
}

#[tokio::test]
async fn dl_list_limits_who_sees_the_table() {
    let t = setup("  dl-list: 1\n");
    let _a = begin(&t, "/sub/big%20%3C1%3E.bin", ALICE).await;
    assert!(
        dls(&t, ALICE).await.is_empty(),
        "only admins with dl-list: 1"
    );
    assert_eq!(dls(&t, BOSS).await.len(), 1);

    let t = setup("  dl-list: 0\n");
    let _a = begin(&t, "/sub/big%20%3C1%3E.bin", ALICE).await;
    assert!(dls(&t, BOSS).await.is_empty(), "nobody with dl-list: 0");
}

/// Regression: the upload rows were escaped in Rust and again by the template (`|e`), so a
/// folder `a & b` showed as `a &amp;amp; b`.
#[tokio::test]
async fn control_panel_upload_rows_are_escaped_once() {
    let t = setup("");
    let hs = serde_json::json!({
        "name": "x<y>.bin", "size": 10, "lmod": 1_700_000_000, "hash": ["A".repeat(44)]
    });
    let mut req = Request::post("/a%20%26%20b/")
        .header("content-type", "application/json")
        .header(ALICE[0].0, ALICE[0].1)
        .header(ALICE[1].0, ALICE[1].1)
        .body(Body::from(hs.to_string()))
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(PROXY.parse::<SocketAddr>().unwrap()));
    let resp = t.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    // JSON carries the names as they are (escaping is the app's job, once)
    let j: serde_json::Value =
        serde_json::from_str(&text(&t, "/?h&j", &[ALICE[0], ALICE[1]]).await).unwrap();
    let up = &j["ups"][0];
    assert_eq!(
        (up["dirName"].as_str(), up["file"].as_str()),
        (Some("a & b"), Some("x<y>.bin")),
        "{j}"
    );
}
