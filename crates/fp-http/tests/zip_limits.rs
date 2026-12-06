//! Folder downloads as zip/tar: who may (`zip_who`, `no_zip`) and how big (`zipmaxn`,
//! `zipmaxs`, `zipmaxt`, `zipmaxu`) — refused with a 403 and a readable reason before any byte
//! of the archive is sent.

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

const PROXY: &str = "10.89.2.1:5555";
const ALICE: &[(&str, &str)] = &[("remote-user", "alice"), ("remote-groups", "user")];

struct T {
    _d: tempfile::TempDir,
    app: axum::Router,
}

/// A volume with 3 files of 10 bytes at the top and 1 in `small/`.
fn setup(flags: &str) -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("root/small")).unwrap();
    for n in ["a.txt", "b.txt", "c.txt", "small/d.txt"] {
        std::fs::write(p.join("root").join(n), "0123456789").unwrap();
    }
    let cfg = format!(
        "[global]\n  xff-src: 10.89.2.1/32\n  idp-h-usr: Remote-User\n  idp-h-grp: Remote-Groups\n\
         [/]\n  {r}/root\n  accs:\n    r: *\n    rw: @user\n  flags:\n{flags}",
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

/// Status and body text (a refused download is short text; an archive is binary, unused).
async fn get(t: &T, uri: &str, hdrs: &[(&str, &str)]) -> (StatusCode, String) {
    let mut b = Request::builder().uri(uri);
    for (k, v) in hdrs {
        b = b.header(*k, *v);
    }
    let mut req = b.body(Body::empty()).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(PROXY.parse::<SocketAddr>().unwrap()));
    let r = t.app.clone().oneshot(req).await.unwrap();
    let s = r.status();
    let body = r.into_body().collect().await.unwrap().to_bytes();
    (s, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn file_and_size_limits_refuse_before_sending() {
    let t = setup("    zipmaxn: 3\n    zipmaxs: 35\n");
    // the whole volume: 4 files, 40 bytes — over both
    let (s, b) = get(&t, "/?zip", &[]).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(b.contains("4 files"), "says what it would have been: {b}");
    // a small folder is fine
    assert_eq!(get(&t, "/small/?zip", &[]).await.0, StatusCode::OK);
    assert_eq!(get(&t, "/small/?tar", &[]).await.0, StatusCode::OK);
}

#[tokio::test]
async fn signed_in_bypass_and_custom_text() {
    let t = setup("    zipmaxn: 1\n    zipmaxu\n    zipmaxt: too big, ask the admin\n");
    let (s, b) = get(&t, "/?zip", &[]).await;
    assert_eq!(
        (s, b.contains("too big, ask the admin")),
        (StatusCode::FORBIDDEN, true),
        "{b}"
    );
    assert_eq!(
        get(&t, "/?zip", ALICE).await.0,
        StatusCode::OK,
        "zipmaxu: signed in passes"
    );
}

#[tokio::test]
async fn who_may_zip() {
    let t = setup("    zip_who: 2\n");
    assert_eq!(
        get(&t, "/?zip", &[]).await.0,
        StatusCode::FORBIDDEN,
        "anonymous"
    );
    assert_eq!(get(&t, "/?zip", ALICE).await.0, StatusCode::OK);
    let t = setup("    no_zip\n");
    assert_eq!(
        get(&t, "/?zip", ALICE).await.0,
        StatusCode::FORBIDDEN,
        "nobody"
    );
    // a plain file download is not affected
    assert_eq!(get(&t, "/a.txt", ALICE).await.0, StatusCode::OK);
}
