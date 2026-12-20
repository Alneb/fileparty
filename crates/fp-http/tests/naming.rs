//! How uploads are named and owned: `rand`/`nrand`, `magic`, `chmod_f`/`chmod_d`, `uid`/`gid`.

use std::net::SocketAddr;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

const PROXY: &str = "10.89.2.1:5555";
const ALICE: &[(&str, &str)] = &[("remote-user", "alice"), ("remote-groups", "user")];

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

/// The stored name from a PUT's reply (its URL's last segment).
fn stored(url: &str) -> String {
    url.trim().rsplit('/').next().unwrap().to_owned()
}

#[tokio::test]
async fn random_names_keep_the_extension() {
    let t = setup("    rand\n    nrand: 12\n");
    let (s, url) = req(&t, "PUT", "/holiday.jpg", ALICE, b"data".to_vec()).await;
    assert_eq!(s, StatusCode::CREATED, "{url}");
    let name = stored(&url);
    let (stem, ext) = name.rsplit_once('.').unwrap();
    assert_eq!((stem.len(), ext), (12, "jpg"), "{name}");
    assert!(stem.chars().all(|c| c.is_ascii_alphanumeric()), "{name}");
    assert!(t.d.path().join("root").join(&name).is_file());
}

#[tokio::test]
async fn magic_names_nameless_uploads_by_content() {
    let t = setup("    magic\n");
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0".to_vec();
    let (s, url) = req(&t, "PUT", "/", ALICE, png.clone()).await;
    assert_eq!(s, StatusCode::CREATED, "{url}");
    let name = stored(&url);
    assert!(name.starts_with("put-") && name.ends_with(".png"), "{name}");
    assert_eq!(
        std::fs::read(t.d.path().join("root").join(&name)).unwrap(),
        png,
        "content intact"
    );
    // unknown content keeps .bin; a named upload is never renamed
    let (_, url) = req(&t, "PUT", "/", ALICE, b"just text".to_vec()).await;
    assert!(stored(&url).ends_with(".bin"), "{url}");
    let (_, url) = req(&t, "PUT", "/named.dat", ALICE, png).await;
    assert_eq!(stored(&url), "named.dat");
}

#[tokio::test]
async fn new_files_and_folders_get_mode_and_owner() {
    // our own uid/gid: the one chown a test may do without root
    let (uid, gid) = {
        let m = std::fs::metadata("/proc/self").unwrap();
        (m.uid(), m.gid())
    };
    let t = setup(&format!(
        "    chmod_f: 640\n    chmod_d: 750\n    uid: {uid}\n    gid: {gid}\n"
    ));
    let (s, url) = req(&t, "PUT", "/new/deeper/f.txt", ALICE, b"x".to_vec()).await;
    assert_eq!(s, StatusCode::CREATED, "{url}");
    let root = t.d.path().join("root");
    let mode = |p: &str| {
        std::fs::metadata(root.join(p))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777
    };
    assert_eq!(mode("new/deeper/f.txt"), 0o640);
    assert_eq!(mode("new"), 0o750, "made by the upload");
    assert_eq!(mode("new/deeper"), 0o750);
    assert_eq!(
        std::fs::metadata(root.join("new/deeper/f.txt"))
            .unwrap()
            .uid(),
        uid
    );
    // a folder that already existed keeps its mode
    std::fs::create_dir(root.join("old")).unwrap();
    std::fs::set_permissions(root.join("old"), std::fs::Permissions::from_mode(0o755)).unwrap();
    req(&t, "PUT", "/old/g.txt", ALICE, b"y".to_vec()).await;
    assert_eq!(mode("old"), 0o755);
    assert_eq!(mode("old/g.txt"), 0o640);
}
