//! `?tail` (follow a growing file) and `POST ?smsg` (a message to the server log).

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, Response, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

const PROXY: &str = "10.89.2.1:5555";
const ALICE: &[(&str, &str)] = &[("remote-user", "alice"), ("remote-groups", "user")];

struct T {
    d: tempfile::TempDir,
    app: axum::Router,
}

fn setup(flags: &str) -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("root")).unwrap();
    std::fs::write(p.join("root/app.log"), "one\ntwo\n").unwrap();
    let cfg = format!(
        "[global]\n  xff-src: 10.89.2.1/32\n  idp-h-usr: Remote-User\n  idp-h-grp: Remote-Groups\n\
         [/]\n  {r}/root\n  accs:\n    r: *\n    rw: @user\n{flags}",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    T {
        d,
        app: fp_http::router(fp_http::AppState::new(snap)),
    }
}

async fn send(t: &T, method: Method, uri: &str, hdrs: &[(&str, &str)]) -> Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in hdrs {
        b = b.header(*k, *v);
    }
    let mut req = b.body(Body::empty()).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(PROXY.parse::<SocketAddr>().unwrap()));
    t.app.clone().oneshot(req).await.unwrap()
}

/// The next data frame that is not a keep-alive NUL, within 5 seconds.
async fn next_text(body: &mut Body) -> String {
    loop {
        let f = tokio::time::timeout(Duration::from_secs(5), body.frame())
            .await
            .expect("no data within 5 s")
            .expect("stream ended")
            .unwrap();
        if let Ok(d) = f.into_data() {
            let s = String::from_utf8_lossy(&d).replace('\0', "");
            if !s.is_empty() {
                return s;
            }
        }
    }
}

#[tokio::test]
async fn tail_streams_appended_bytes() {
    let t = setup("");
    let resp = send(&t, Method::GET, "/app.log?tail=-4", ALICE).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers().get("content-length").is_none());
    let mut body = resp.into_body();
    assert_eq!(next_text(&mut body).await, "two\n");
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(t.d.path().join("root/app.log"))
        .unwrap();
    f.write_all(b"three\n").unwrap();
    assert_eq!(next_text(&mut body).await, "three\n");
    // truncated: a notice, then the new content from the start
    std::fs::write(t.d.path().join("root/app.log"), "x\n").unwrap();
    let mut got = String::new();
    while !got.contains("x\n") {
        got += &next_text(&mut body).await;
    }
    assert!(got.contains("file size decreased"), "{got:?}");
}

#[tokio::test]
async fn tail_who_decides() {
    // default: signed-in users only
    let t = setup("");
    let r = send(&t, Method::GET, "/app.log?tail", &[]).await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    // everyone
    let t = setup("  flags:\n    tail_who: 3\n");
    let r = send(&t, Method::GET, "/app.log?tail", &[]).await;
    assert_eq!(r.status(), StatusCode::OK);
    // nobody
    let t = setup("  flags:\n    notail\n");
    let r = send(&t, Method::GET, "/app.log?tail", ALICE).await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn smsg_is_accepted_by_post_only() {
    let t = setup("");
    let r = send(&t, Method::POST, "/?smsg=hello", &[]).await;
    assert_eq!(r.status(), StatusCode::ACCEPTED);
    let b = r.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&b[..], b"k");
    // a GET is a plain listing request, not a log write
    let r = send(&t, Method::GET, "/?smsg=hello", &[]).await;
    assert_ne!(r.status(), StatusCode::ACCEPTED);
}
