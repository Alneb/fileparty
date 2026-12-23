//! `/.cpr/metrics` (`--stats`, upstream's metrics.py): who may read it, and that its numbers are
//! the server's (indexed files and bytes per volume, requests counted, unfinished uploads).

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use tower::ServiceExt;

struct T {
    _d: tempfile::TempDir,
    app: axum::Router,
    _ix: fp_db::Indexer,
}

/// `/` with three files (6 bytes): boss is its admin, watcher is listed in `stats-u`, al only reads.
fn setup(global: &str) -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("root/sub")).unwrap();
    std::fs::write(p.join("root/a.txt"), "a").unwrap();
    std::fs::write(p.join("root/b.txt"), "bb").unwrap();
    std::fs::write(p.join("root/sub/c.txt"), "ccc").unwrap();
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {r}/hist\n{global}\
         [accounts]\n  al: alpw\n  boss: bosspw\n  watcher: wpw\n\
         [/]\n  {r}/root\n  accs:\n    r: al, watcher\n    A: boss\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let ix = fp_db::Indexer::start(&snap.vfs);
    assert!(ix.wait_idle(Duration::from_secs(20)));
    let state = fp_http::AppState::new(snap).with_indexer(ix.clone());
    T {
        _d: d,
        app: fp_http::router(state),
        _ix: ix,
    }
}

async fn get(t: &T, uri: &str) -> (StatusCode, String) {
    let mut req = Request::get(uri)
        .header(header::HOST, "files.example")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()));
    let r = t.app.clone().oneshot(req).await.unwrap();
    let s = r.status();
    let b = r.into_body().collect().await.unwrap().to_bytes();
    (s, String::from_utf8_lossy(&b).into_owned())
}

/// The value of the sample line that starts with `key ` (e.g. `cpp_vol_files{vol="/"}`).
fn sample(body: &str, key: &str) -> Option<u64> {
    body.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(' ')?.parse().ok())
}

#[tokio::test]
async fn off_by_default_even_for_admins() {
    let t = setup("");
    assert_eq!(
        get(&t, "/.cpr/metrics?pw=bosspw").await.0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn admins_and_stats_u_read_it_others_do_not() {
    let t = setup("  stats\n  stats-u: watcher\n");
    assert_eq!(
        get(&t, "/.cpr/metrics").await.0,
        StatusCode::FORBIDDEN,
        "anonymous"
    );
    assert_eq!(
        get(&t, "/.cpr/metrics?pw=alpw").await.0,
        StatusCode::FORBIDDEN,
        "a reader"
    );
    let (s, body) = get(&t, "/.cpr/metrics?pw=bosspw").await;
    assert_eq!(s, StatusCode::OK, "the admin: {body}");
    assert_eq!(
        get(&t, "/.cpr/metrics?pw=wpw").await.0,
        StatusCode::OK,
        "a stats-u user"
    );

    // the index's numbers for the volume: 3 files, 6 bytes
    assert_eq!(sample(&body, "cpp_vol_files{vol=\"/\"}"), Some(3), "{body}");
    assert_eq!(sample(&body, "cpp_vol_bytes{vol=\"/\"}"), Some(6), "{body}");
    assert_eq!(
        sample(&body, "cpp_vol_files{vol=\"total\"}"),
        Some(3),
        "{body}"
    );
    assert_eq!(
        sample(&body, "cpp_unf_files{vol=\"total\"}"),
        Some(0),
        "{body}"
    );
    assert!(
        sample(&body, "cpp_disk_size_bytes{vol=\"/\"}").is_some_and(|n| n > 0),
        "{body}"
    );
    assert!(body.ends_with("# EOF\n"), "OpenMetrics ends with # EOF");
}

#[tokio::test]
async fn requests_are_counted() {
    let t = setup("  stats\n");
    let n = |b: &str| sample(b, "cpp_http_reqs_total").unwrap();
    let first = n(&get(&t, "/.cpr/metrics?pw=bosspw").await.1);
    for _ in 0..5 {
        get(&t, "/a.txt").await;
    }
    let after = n(&get(&t, "/.cpr/metrics?pw=bosspw").await.1);
    assert_eq!(
        after - first,
        6,
        "five file reads and the metrics request itself"
    );
}

#[tokio::test]
async fn nos_switches_leave_groups_out() {
    let t = setup("  stats\n  nos-hdd\n  nos-vol\n  nos-unf\n  nos-dup\n");
    let (s, body) = get(&t, "/.cpr/metrics?pw=bosspw").await;
    assert_eq!(s, StatusCode::OK);
    for gone in ["cpp_disk_", "cpp_vol_", "cpp_unf_"] {
        assert!(!body.contains(gone), "{gone} should be left out: {body}");
    }
    assert!(body.contains("cpp_uptime_seconds"));
}
