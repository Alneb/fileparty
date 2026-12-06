//! `POST act=chpw` from the control panel: the CSRF guard, the reply and cookie, and that the
//! new password (not the old one) signs in afterwards.

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use tower::ServiceExt;

struct T {
    _d: tempfile::TempDir,
    app: axum::Router,
}

fn setup() -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("root")).unwrap();
    let cfg = format!(
        "[global]\n  chpw\n  chpw-db: {r}/pw.json\n[accounts]\n  bob: hunter22\n\
         [/]\n  {r}/root\n  accs:\n    r: bob\n",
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

async fn send(t: &T, mut req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    req.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()));
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let (s, h) = (resp.status(), resp.headers().clone());
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, h, String::from_utf8_lossy(&b).into_owned())
}

fn chpw(pw_now: &str, new: &str, site: Option<&str>) -> Request<Body> {
    let body = format!(
        "--XX\r\ncontent-disposition: form-data; name=\"act\"\r\n\r\nchpw\r\n\
         --XX\r\ncontent-disposition: form-data; name=\"pw\"\r\n\r\n{new}\r\n--XX--\r\n"
    );
    let mut b = Request::post(format!("/?pw={pw_now}"))
        .header("content-type", "multipart/form-data; boundary=XX")
        .header("accept", "text/html")
        .header("host", "files.example");
    if let Some(s) = site {
        b = b.header("sec-fetch-site", s);
    }
    b.body(Body::from(body)).unwrap()
}

async fn ls_status(t: &T, pw: &str) -> StatusCode {
    let req = Request::get(format!("/?ls&pw={pw}"))
        .body(Body::empty())
        .unwrap();
    send(t, req).await.0
}

#[tokio::test]
async fn chpw_form_changes_the_password_only_from_our_own_pages() {
    let t = setup();
    // the control panel (`?h&j`) offers it to a signed-in account only
    let page = |pw: &str| {
        Request::get(format!("/?h&j{pw}"))
            .body(Body::empty())
            .unwrap()
    };
    assert!(
        send(&t, page("&pw=hunter22"))
            .await
            .2
            .contains("\"chpw\":true")
    );
    assert!(!send(&t, page("")).await.2.contains("\"chpw\":true"));

    // a cross-site form (CSRF) is refused and changes nothing
    let (s, _, b) = send(&t, chpw("hunter22", "evil-choice", Some("cross-site"))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(ls_status(&t, "hunter22").await, StatusCode::OK);

    // too short: refused with upstream's message
    let (s, _, b) = send(&t, chpw("hunter22", "short", Some("same-origin"))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(b.contains("minimum password length: 8"), "{b}");

    let (s, h, b) = send(&t, chpw("hunter22", "correct horse", Some("same-origin"))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(b.contains("new password OK"));
    assert!(
        h.get(header::SET_COOKIE).is_some(),
        "a fresh session for this browser"
    );
    assert_eq!(ls_status(&t, "correct%20horse").await, StatusCode::OK);
    assert_ne!(ls_status(&t, "hunter22").await, StatusCode::OK);
}
