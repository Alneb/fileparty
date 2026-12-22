//! The CSRF guard (`cors.rs`, upstream `_cors`): state-changing requests from a foreign page are
//! refused before any handler runs; our own pages, `acao` origins, `PW:` clients and
//! non-browser clients pass; reads are never checked.

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

struct T {
    d: tempfile::TempDir,
    app: axum::Router,
}

fn setup() -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("root")).unwrap();
    std::fs::write(p.join("root/keep.txt"), "k").unwrap();
    let cfg = format!(
        "[global]\n  acao: https://notes.example, *\n  allow-csrf\n[accounts]\n  bob: hunter22\n\
         [/]\n  {r}/root\n  accs:\n    rwmd: *\n",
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

async fn send(t: &T, mut req: Request<Body>) -> (StatusCode, String) {
    req.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()));
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let s = resp.status();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, String::from_utf8_lossy(&b).into_owned())
}

/// `method uri` as a browser on `origin` would send it (`None` = no Origin header).
fn req(method: &str, uri: &str, hdrs: &[(&str, &str)]) -> Request<Body> {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "files.example:8443");
    for (k, v) in hdrs {
        b = b.header(*k, *v);
    }
    b.body(Body::from("data")).unwrap()
}

const EVIL: &[(&str, &str)] = &[
    ("origin", "https://evil.example"),
    ("sec-fetch-site", "cross-site"),
];

#[tokio::test]
async fn foreign_pages_cannot_change_anything() {
    let t = setup();
    let root = t.d.path().join("root");
    for (m, uri) in [
        ("PUT", "/a.txt"),
        ("POST", "/?delete"),
        ("DELETE", "/keep.txt"),
        ("MKCOL", "/newdir"),
        ("MOVE", "/keep.txt"),
        ("COPY", "/keep.txt"),
        ("PROPPATCH", "/keep.txt"),
        ("LOCK", "/keep.txt"),
        ("PROPFIND", "/"),
    ] {
        let (s, b) = send(&t, req(m, uri, EVIL)).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{m} {uri}: {b}");
        assert!(b.contains("cors"), "{b}");
    }
    // a sandboxed iframe: no Origin, but the browser says cross-site
    let (s, _) = send(
        &t,
        req("PUT", "/b.txt", &[("sec-fetch-site", "cross-site")]),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = send(&t, req("PUT", "/b.txt", &[("origin", "null")])).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(root.join("keep.txt").exists());
    assert!(!root.join("a.txt").exists() && !root.join("b.txt").exists());
    assert!(!root.join("newdir").exists());

    // reads are never checked
    let (s, _) = send(&t, req("GET", "/keep.txt", EVIL)).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn own_pages_listed_origins_pw_clients_and_tools_pass() {
    let t = setup();
    let root = t.d.path().join("root");
    let cases: [(&str, &[(&str, &str)]); 6] = [
        // our own page (the port and a trailing slash do not matter)
        (
            "own.txt",
            &[
                ("origin", "http://files.example"),
                ("sec-fetch-site", "same-origin"),
            ],
        ),
        ("own2.txt", &[("origin", "http://FILES.example:8443/")]),
        // behind the TLS proxy
        (
            "tls.txt",
            &[
                ("origin", "https://files.example"),
                ("x-forwarded-proto", "https"),
            ],
        ),
        // `acao`
        (
            "notes.txt",
            &[
                ("origin", "https://notes.example"),
                ("sec-fetch-site", "same-site"),
            ],
        ),
        // a `PW:` client
        (
            "pw.txt",
            &[("origin", "https://evil.example"), ("pw", "hunter22")],
        ),
        // curl, rclone, WebDAV clients: no browser headers
        ("tool.txt", &[]),
    ];
    for (name, hdrs) in cases {
        let (s, b) = send(&t, req("PUT", &format!("/{name}"), hdrs)).await;
        assert!(s.is_success(), "{name}: {s} {b}");
        assert!(root.join(name).exists(), "{name}");
    }
    // `acao: *` is not a wildcard for the CSRF check; `allow-csrf` is refused (a warning)
    let (s, _) = send(&t, req("PUT", "/x.txt", EVIL)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}
