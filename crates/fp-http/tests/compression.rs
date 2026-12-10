//! Response compression: generated text (listings) is compressed when the client asks; file
//! downloads never are (ranges and sendfile keep working).

use std::io::Read as _;
use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

const PROXY: &str = "10.89.2.1:5555";

struct T {
    d: tempfile::TempDir,
    app: axum::Router,
}

/// A volume with a few small files; `flags` go under the volume.
fn setup(flags: &str) -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("root/small")).unwrap();
    for n in ["a.txt", "b.txt", "c.txt", "small/d.txt"] {
        std::fs::write(p.join("root").join(n), "x").unwrap();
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
        d,
        app: fp_http::router(fp_http::AppState::new(snap)),
    }
}

/// Status and body text.
#[allow(dead_code)]
async fn req(
    t: &T,
    method: &str,
    uri: &str,
    hdrs: &[(&str, &str)],
    body: Vec<u8>,
) -> (StatusCode, String) {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in hdrs {
        b = b.header(*k, *v);
    }
    let mut req = b.body(Body::from(body)).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(PROXY.parse::<SocketAddr>().unwrap()));
    let r = t.app.clone().oneshot(req).await.unwrap();
    let s = r.status();
    let body = r.into_body().collect().await.unwrap().to_bytes();
    (s, String::from_utf8_lossy(&body).into_owned())
}

/// Status, Content-Encoding and raw body bytes.
async fn raw(t: &T, uri: &str, hdrs: &[(&str, &str)]) -> (StatusCode, Option<String>, Vec<u8>) {
    let mut b = Request::builder().uri(uri);
    for (k, v) in hdrs {
        b = b.header(*k, *v);
    }
    let mut r = b.body(Body::empty()).unwrap();
    r.extensions_mut()
        .insert(ConnectInfo(PROXY.parse::<SocketAddr>().unwrap()));
    let r = t.app.clone().oneshot(r).await.unwrap();
    let enc = r
        .headers()
        .get("content-encoding")
        .map(|v| v.to_str().unwrap().to_owned());
    (
        r.status(),
        enc,
        r.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
}

#[tokio::test]
async fn listings_compress_downloads_do_not() {
    let t = setup("");
    // enough entries for a listing above the 1 KiB floor
    for i in 0..60 {
        std::fs::write(
            t.d.path()
                .join("root")
                .join(format!("file-number-{i:03}.txt")),
            "x",
        )
        .unwrap();
    }
    std::fs::write(t.d.path().join("root/big.json"), "{\"a\": 1}".repeat(500)).unwrap();
    let gz = &[("accept-encoding", "gzip")][..];
    let (s, enc, body) = raw(&t, "/?ls", gz).await;
    assert_eq!((s, enc.as_deref()), (StatusCode::OK, Some("gzip")));
    let mut plain = String::new();
    flate2::read::GzDecoder::new(&body[..])
        .read_to_string(&mut plain)
        .unwrap();
    let (_, none, direct) = raw(&t, "/?ls", &[]).await;
    assert_eq!(none, None, "no Accept-Encoding: sent as is");
    assert_eq!(plain.as_bytes(), &direct[..], "same listing either way");
    // a file — even a big JSON file — is never compressed
    let (s, enc, _) = raw(&t, "/big.json", gz).await;
    assert_eq!((s, enc), (StatusCode::OK, None));
}
