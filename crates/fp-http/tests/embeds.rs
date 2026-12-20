//! Folder documents in listings (`crates/fp-http/src/embeds.rs`): README / PREADME markdown and
//! .prologue / .epilogue HTML, upstream's slot rules, `no_readme` / `no_logues`, `g`-only
//! access, and the stock page never pasting a logue into itself (session 006).

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use http_body_util::BodyExt;
use tower::ServiceExt;

fn app(global: &str) -> (tempfile::TempDir, axum::Router) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for sub in [
        "root/docs",
        "root/both",
        "root/case",
        "root/big",
        "off/x",
        "gonly/a",
        "gonly/b",
    ] {
        std::fs::create_dir_all(p.join(sub)).unwrap();
    }
    std::fs::write(p.join("root/docs/README.md"), "# below").unwrap();
    std::fs::write(p.join("root/docs/PREADME.md"), "# above").unwrap();
    std::fs::write(p.join("root/docs/.prologue.html"), "<b>pro</b>").unwrap();
    // an epilogue takes the README's slot
    std::fs::write(p.join("root/both/README.md"), "# hidden by the epilogue").unwrap();
    std::fs::write(p.join("root/both/.epilogue.html"), "<i>epi</i>").unwrap();
    std::fs::write(p.join("root/case/ReadMe.MD"), "# any case").unwrap();
    std::fs::write(p.join("root/big/README.md"), vec![b'x'; (1 << 20) + 1]).unwrap();
    std::fs::write(p.join("off/x/README.md"), "# off").unwrap();
    std::fs::write(p.join("gonly/a/README.md"), "# exact").unwrap();
    std::fs::write(p.join("gonly/b/ReadMe.MD"), "# other case").unwrap();
    std::fs::write(p.join("off/x/.prologue.html"), "off").unwrap();
    let cfg = format!(
        "[global]\n  name: T\n{global}\
         [/]\n  {r}/root\n  accs:\n    r: *\n\
         [/off]\n  {r}/off\n  accs:\n    r: *\n  flags:\n    no_readme\n    no_logues\n\
         [/gonly]\n  {r}/gonly\n  accs:\n    g: *\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    (d, fp_http::router(fp_http::AppState::new(snap)))
}

async fn get(app: &axum::Router, uri: &str, hdrs: &[(&str, &str)]) -> String {
    let mut b = Request::get(uri);
    for (k, v) in hdrs {
        b = b.header(*k, *v);
    }
    let mut req = b.body(Body::empty()).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()));
    let resp = app.clone().oneshot(req).await.unwrap();
    String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned()
}

async fn ls(app: &axum::Router, vp: &str) -> (Vec<String>, Vec<String>) {
    let v: serde_json::Value =
        serde_json::from_str(&get(app, &format!("{vp}?ls"), &[]).await).unwrap();
    let pair = |k: &str| {
        v[k].as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    (pair("logues"), pair("readmes"))
}

#[tokio::test]
async fn slots_names_and_flags() {
    let (_d, app) = app("");
    // prologue wins slot 0 over PREADME; README fills slot 1
    assert_eq!(
        ls(&app, "/docs/").await,
        (
            vec!["<b>pro</b>".into(), "".into()],
            vec!["".into(), "# below".into()]
        )
    );
    assert_eq!(
        ls(&app, "/both/").await,
        (
            vec!["".into(), "<i>epi</i>".into()],
            vec!["".into(), "".into()]
        )
    );
    assert_eq!(
        ls(&app, "/case/").await.1,
        ["", "# any case"],
        "listed names match in any case"
    );
    assert_eq!(
        ls(&app, "/big/").await.1,
        ["", ""],
        "over 1 MiB is not embedded"
    );
    assert_eq!(
        ls(&app, "/off/x/").await,
        (vec!["".into(), "".into()], vec!["".into(), "".into()])
    );
}

#[tokio::test]
async fn get_only_access_gets_exact_names() {
    let (_d, app) = app("");
    let v: serde_json::Value = serde_json::from_str(&get(&app, "/gonly/a/?ls", &[]).await).unwrap();
    assert_eq!(v["readmes"][1], "# exact");
    assert!(v["files"].as_array().unwrap().is_empty(), "g lists nothing");
    let v: serde_json::Value = serde_json::from_str(&get(&app, "/gonly/b/?ls", &[]).await).unwrap();
    assert_eq!(
        v["readmes"][1], "",
        "no listing → only the exact default names"
    );
}
