//! Bans for 403/404 replies (`ban-404`, `ban-403`, `ban-url`, `nonsus-urls`, `dont-ban`): who
//! gets counted, what is ignored, and that a ban then refuses everything.

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

fn app(extra: &str) -> (tempfile::TempDir, axum::Router) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for s in ["pub", "drop"] {
        std::fs::create_dir_all(p.join(s)).unwrap();
    }
    std::fs::write(p.join("drop/known.txt"), "k").unwrap();
    // `/` is the GET-only volume (nonsus-urls are anchored at the root), `/pub` is readable
    let cfg = format!(
        "[global]\n  ban-404: 3,60,1440\n  ban-403: 3,2,1440\n  ban-url: 1,2,1440\n{extra}\
         [accounts]\n  bob: hunter22\n\
         [/]\n  {r}/drop\n  accs:\n    g: *\n\
         [/pub]\n  {r}/pub\n  accs:\n    r: *\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    (d, fp_http::router(fp_http::AppState::new(snap)))
}

async fn get(app: &axum::Router, ip: &str, uri: &str, hdrs: &[(&str, &str)]) -> StatusCode {
    let mut b = Request::get(uri);
    for (k, v) in hdrs {
        b = b.header(*k, *v);
    }
    let mut req = b.body(Body::empty()).unwrap();
    req.extensions_mut().insert(ConnectInfo(
        format!("{ip}:5555").parse::<SocketAddr>().unwrap(),
    ));
    let resp = app.clone().oneshot(req).await.unwrap();
    let s = resp.status();
    let _ = resp.into_body().collect().await;
    s
}

#[tokio::test]
async fn probing_a_get_only_folder_bans_but_readers_and_repeats_do_not() {
    let (_d, app) = setup_default();
    let prober = "192.0.2.10";
    // repeats of one path and the harmless names do not count
    for _ in 0..10 {
        assert_eq!(
            get(&app, prober, "/same.txt", &[]).await,
            StatusCode::NOT_FOUND
        );
    }
    for p in ["/favicon.ico", "/robots.txt", "/.well-known/x"] {
        get(&app, prober, p, &[]).await;
    }
    assert_eq!(get(&app, prober, "/known.txt", &[]).await, StatusCode::OK);
    // three more distinct misses: over the limit of 3 → banned from everything
    for p in ["/a", "/b", "/c"] {
        assert_eq!(get(&app, prober, p, &[]).await, StatusCode::NOT_FOUND);
    }
    assert_eq!(
        get(&app, prober, "/known.txt", &[]).await,
        StatusCode::FORBIDDEN,
        "banned"
    );
    assert_eq!(get(&app, prober, "/pub/", &[]).await, StatusCode::FORBIDDEN);
    // another client is not affected
    assert_eq!(
        get(&app, "192.0.2.11", "/known.txt", &[]).await,
        StatusCode::OK
    );

    // a reader's 404s never count (they can list what exists)
    let reader = "192.0.2.20";
    for i in 0..20 {
        assert_eq!(
            get(&app, reader, &format!("/pub/missing{i}"), &[]).await,
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(get(&app, reader, "/pub/", &[]).await, StatusCode::OK);
}

fn setup_default() -> (tempfile::TempDir, axum::Router) {
    app("")
}

#[tokio::test]
async fn scanner_urls_ban_fast_and_dont_ban_exempts() {
    let (_d, app) = setup_default();
    let scanner = "192.0.2.30";
    // ban-url: 1 → the second distinct .php miss bans
    get(&app, scanner, "/wp-login.php", &[]).await;
    get(&app, scanner, "/xmlrpc.php", &[]).await;
    assert_eq!(
        get(&app, scanner, "/known.txt", &[]).await,
        StatusCode::FORBIDDEN
    );

    // dont-ban: auth — a signed-in account is never banned
    let (_d, app) = app_with("  dont-ban: auth\n");
    let bob = "192.0.2.40";
    for i in 0..10 {
        get(&app, bob, &format!("/x{i}.php?pw=hunter22"), &[]).await;
    }
    assert_eq!(
        get(&app, bob, "/known.txt?pw=hunter22", &[]).await,
        StatusCode::OK
    );
}

fn app_with(extra: &str) -> (tempfile::TempDir, axum::Router) {
    app(extra)
}
