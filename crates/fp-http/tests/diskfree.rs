//! The listing's info line (`srvinf`, `crates/fp-http/src/diskfree.rs`): the server name
//! escaped as HTML or hidden (`nih`), "X free of Y" by `du_who` (`-nid` = nobody), and a
//! `vmaxb` cap as the total (session 006).

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use http_body_util::BodyExt;
use tower::ServiceExt;

/// `u:pw`
const USER: &[(&str, &str)] = &[("authorization", "Basic dTpwdw==")];
const SEP: &str = "</span> // <span>";

fn app(global: &str) -> (tempfile::TempDir, axum::Router) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for sub in ["root", "auth", "w", "no", "cap"] {
        std::fs::create_dir_all(p.join(sub)).unwrap();
    }
    let cfg = format!(
        "[global]\n  name: <T&>\n{global}\
         [accounts]\n  u: pw\n\
         [/]\n  {r}/root\n  accs:\n    r: *\n\
         [/auth]\n  {r}/auth\n  accs:\n    r: *\n  flags:\n    du_who: auth\n\
         [/w]\n  {r}/w\n  accs:\n    r: *\n    rw: u\n  flags:\n    du_who: w\n\
         [/no]\n  {r}/no\n  accs:\n    r: *\n  flags:\n    nid\n\
         [/cap]\n  {r}/cap\n  accs:\n    r: *\n  flags:\n    e2ds\n    vmaxb: 1m\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    (d, fp_http::router(fp_http::AppState::new(snap)))
}

async fn srvinf(app: &axum::Router, uri: &str, hdrs: &[(&str, &str)]) -> String {
    let mut b = Request::get(uri);
    for (k, v) in hdrs {
        b = b.header(*k, *v);
    }
    let mut req = b.body(Body::empty()).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()));
    let resp = app.clone().oneshot(req).await.unwrap();
    assert!(resp.status().is_success(), "{uri}: {}", resp.status());
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
    j["srvinf"].as_str().unwrap().to_owned()
}

/// `"<free> free of <total>"` → both parts, checked for upstream's shape (`15.0 GiB`).
fn disk_part(s: &str) -> Option<(String, String)> {
    let d = s.split(SEP).find(|p| p.contains(" free of "))?;
    let (free, total) = d.split_once(" free of ").unwrap();
    for x in [free, total] {
        let (n, unit) = x.split_once(' ').unwrap_or_else(|| panic!("{x:?}"));
        assert!(n.len() <= 4 && n.parse::<f64>().is_ok(), "{x:?}");
        assert!(
            ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"].contains(&unit),
            "{x:?}"
        );
    }
    Some((free.into(), total.into()))
}

#[tokio::test]
async fn name_escaped_then_free_space_for_everyone_by_default() {
    let (_d, app) = app("");
    let s = srvinf(&app, "/?ls", &[]).await;
    assert!(s.starts_with(&format!("&lt;T&amp;&gt;{SEP}")), "{s}");
    assert!(disk_part(&s).is_some(), "{s}");
    // the virtual root has no disk
    let (_d2, app2) = app_with_virtual_root();
    let s = srvinf(&app2, "/?ls", &[]).await;
    assert_eq!(s, "N");
}

fn app_with_virtual_root() -> (tempfile::TempDir, axum::Router) {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("a")).unwrap();
    let cfg = format!(
        "[global]\n  name: N\n[/a]\n  {}/a\n  accs:\n    r: *\n",
        d.path().display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    (d, fp_http::router(fp_http::AppState::new(snap)))
}

#[tokio::test]
async fn du_who_decides_who_sees_it() {
    let (_d, app) = app("");
    assert!(disk_part(&srvinf(&app, "/auth/?ls", &[]).await).is_none());
    assert!(disk_part(&srvinf(&app, "/auth/?ls", USER).await).is_some());
    assert!(disk_part(&srvinf(&app, "/w/?ls", &[]).await).is_none());
    assert!(disk_part(&srvinf(&app, "/w/?ls", USER).await).is_some());
    assert_eq!(srvinf(&app, "/no/?ls", USER).await, "&lt;T&amp;&gt;");
}

#[tokio::test]
async fn global_nid_and_nih() {
    let (_d, app) = app("  nid\n  nih\n");
    // nid as a global is every volume's default; nih drops the name
    assert_eq!(srvinf(&app, "/?ls", USER).await, "");
    // a volume's own du_who still wins over the global default
    assert!(disk_part(&srvinf(&app, "/auth/?ls", USER).await).is_some());
}

#[tokio::test]
async fn vmaxb_is_the_total() {
    let (_d, app) = app("");
    let (free, total) = disk_part(&srvinf(&app, "/cap/?ls", &[]).await).unwrap();
    assert_eq!(total, "1.0 MiB");
    assert_eq!(free, "1.0 MiB", "nothing indexed yet: the cap is all free");
}
