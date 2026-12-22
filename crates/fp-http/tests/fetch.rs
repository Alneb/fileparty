//! The Downloads page's API: who may use it, what a text means, and a file arriving in the
//! owner's folder (the last with the real tools; skipped where they are not installed).

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

struct T {
    d: tempfile::TempDir,
    app: axum::Router,
}

/// `ad`: admin; `al` may download and write to `/in`; `bo` is just an account.
async fn setup(extra: &str) -> T {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().display().to_string();
    for f in ["in", "ro", "hist"] {
        std::fs::create_dir_all(d.path().join(f)).unwrap();
    }
    let cfg = format!(
        "[global]\n  hist: {r}/hist\n{extra}[accounts]\n  ad: adpassword\n  al: alpassword\n  bo: bopassword\n\
         [/in]\n  {r}/in\n  accs:\n    rw: al, bo\n    A: ad\n[/ro]\n  {r}/ro\n  accs:\n    r: al\n"
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let st = fp_http::AppState::new(snap).with_fetch().await.unwrap();
    T {
        d,
        app: fp_http::router(st),
    }
}

async fn call(t: &T, who: &str, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let mut rq = Request::builder().method(method).uri(uri);
    if !who.is_empty() {
        rq = rq.header("PW", format!("{who}password"));
    }
    let mut rq = rq.body(Body::from(body.to_string())).unwrap();
    rq.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
    let rs = t.app.clone().oneshot(rq).await.unwrap();
    let s = rs.status();
    let b = rs.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread")]
async fn who_may_use_it() {
    let off = setup("").await;
    assert_eq!(
        call(&off, "ad", "GET", "/.cpr/fetch", json!({})).await.0,
        404
    );
    let t = setup("  fetch\n  fetch-accs: al\n").await;
    for (who, want) in [("", 401), ("bo", 403), ("al", 200), ("ad", 200)] {
        let (s, _) = call(&t, who, "GET", "/.cpr/fetch", json!({})).await;
        assert_eq!(s, want, "{who:?}");
    }
    for dir in ["/ro", "/nowhere", "/"] {
        let (s, _) = call(
            &t,
            "al",
            "POST",
            "/.cpr/fetch",
            json!({"text": "https://e.org/x", "dir": dir}),
        )
        .await;
        assert!(s == 403 || s == 404, "{dir}: {s}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_is_explained_before_it_starts() {
    let t = setup("  fetch\n").await;
    let text = "https://u:secret@e.org/a%20b.zip\nmagnet:?xt=urn:btih:c12fe1c06bba254a9dc9f519b335aa7c1367a88a&dn=My+File\ncurl -T x https://e.org";
    let (s, v) = call(
        &t,
        "ad",
        "POST",
        "/.cpr/fetch/check",
        json!({ "text": text }),
    )
    .await;
    assert_eq!(s, 200);
    let f = &v["found"];
    assert_eq!(f[0]["title"], "a b.zip");
    assert_eq!(f[1]["title"], "My File");
    assert!(f[1]["error"].as_str().unwrap().contains("qBittorrent"));
    assert_eq!(f[2]["kind"], "error");
    assert!(!v.to_string().contains("secret"), "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_arrives_and_only_its_owner_sees_it() {
    let tools = fp_fetch::Tools::discover();
    if tools.aria2.is_none() || tools.curl.is_none() {
        eprintln!("skipped: aria2c and curl are needed");
        return;
    }
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/song.txt", l.local_addr().unwrap());
    tokio::spawn(async move {
        let app = axum::Router::new().fallback(|| async { "la la" });
        axum::serve(l, app).await.unwrap();
    });
    let t = setup("  fetch\n  fetch-accs: *\n  fetch-lan: 127.0.0.0/8\n").await;
    for _ in 0..2 {
        let (s, v) = call(
            &t,
            "al",
            "POST",
            "/.cpr/fetch",
            json!({"text": url, "dir": "/in"}),
        )
        .await;
        assert_eq!(s, 201, "{v}");
    }
    let t0 = Instant::now();
    let rows = loop {
        let (_, v) = call(&t, "al", "GET", "/.cpr/fetch", json!({})).await;
        let rows = v["rows"].as_array().unwrap().clone();
        if rows.iter().all(|r| r["state"] == "done") {
            break rows;
        }
        assert!(t0.elapsed() < Duration::from_secs(40), "{v}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(rows.len(), 2);
    let names: Vec<&str> = rows.iter().map(|r| r["path"].as_str().unwrap()).collect();
    assert!(
        names.contains(&"/in/song.txt") && names[0] != names[1],
        "{names:?}"
    );
    for n in names {
        let f = t.d.path().join(n.trim_start_matches('/'));
        assert_eq!(std::fs::read_to_string(f).unwrap(), "la la");
    }
    let left = std::fs::read_dir(t.d.path().join("in")).unwrap().count();
    assert_eq!(left, 2, "no staging folder is left");
    let (_, v) = call(&t, "bo", "GET", "/.cpr/fetch", json!({})).await;
    assert_eq!(v["rows"].as_array().unwrap().len(), 0);
    let id = rows[0]["id"].as_str().unwrap();
    let uri = format!("/.cpr/fetch/{id}");
    assert_eq!(
        call(&t, "bo", "POST", &uri, json!({"action": "remove"}))
            .await
            .0,
        404
    );
    assert_eq!(
        call(&t, "al", "POST", &uri, json!({"action": "pause"}))
            .await
            .0,
        409
    );
    assert_eq!(
        call(&t, "al", "POST", &uri, json!({"action": "remove"}))
            .await
            .0,
        204
    );
    let (_, v) = call(&t, "ad", "GET", "/.cpr/fetch", json!({})).await;
    assert_eq!(v["rows"].as_array().unwrap().len(), 1);
}
