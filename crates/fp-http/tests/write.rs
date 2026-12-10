//! Phase 4 writes through the router: PUT, multipart bput, mkdir, new_md, tput, act=zip.

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use tower::ServiceExt;

struct T {
    d: tempfile::TempDir,
    app: axum::Router,
    ix: fp_db::Indexer,
}

fn setup() -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for dir in ["pub", "drop"] {
        std::fs::create_dir_all(p.join(dir)).unwrap();
    }
    std::fs::write(p.join("pub/a.txt"), "a").unwrap();
    std::fs::write(p.join("pub/b.txt"), "bb").unwrap();
    // al: read/write/move (no delete); boss: everything, admin included
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {r}/hist\n[accounts]\n  al: alpw\n  boss: bosspw\n\
         [/]\n  {r}/pub\n  accs:\n    r: *\n    rwm: al\n    rwmda.: boss\n\
         [/.drop]\n  {r}/drop\n  accs:\n    w: al\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let ix = fp_db::Indexer::start(&snap.vfs);
    assert!(ix.wait_idle(Duration::from_secs(20)));
    T {
        d,
        app: fp_http::router(fp_http::AppState::new(snap).with_indexer(ix.clone())),
        ix,
    }
}

async fn send(t: &T, req: Request<Body>) -> Response {
    let mut req = req;
    req.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()));
    t.app.clone().oneshot(req).await.unwrap()
}

async fn text(r: Response) -> String {
    String::from_utf8_lossy(&r.into_body().collect().await.unwrap().to_bytes()).into_owned()
}

fn put(uri: &str, body: &'static str) -> Request<Body> {
    Request::put(uri)
        .header(header::HOST, "files.example")
        .header(header::CONTENT_LENGTH, body.len())
        .body(Body::from(body))
        .unwrap()
}

/// A multipart body: (field, optional file name, value).
fn form(uri: &str, fields: &[(&str, Option<&str>, &str)]) -> Request<Body> {
    let mut b = String::new();
    for (k, f, v) in fields {
        b += "--XyZ\r\n";
        match f {
            Some(f) => {
                b += &format!("Content-Disposition: form-data; name=\"{k}\"; filename=\"{f}\"\r\n");
                b += "Content-Type: application/octet-stream\r\n\r\n";
            }
            None => b += &format!("Content-Disposition: form-data; name=\"{k}\"\r\n\r\n"),
        }
        b += v;
        b += "\r\n";
    }
    b += "--XyZ--\r\n";
    Request::post(uri)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=XyZ")
        .header(header::ACCEPT, "application/json")
        .body(Body::from(b))
        .unwrap()
}

fn read(t: &T, rel: &str) -> String {
    std::fs::read_to_string(t.d.path().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[tokio::test]
async fn put_keeps_or_replaces() {
    let t = setup();
    let r = send(&t, put("/new/x.txt?pw=alpw", "hello")).await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(
        r.headers()[header::LOCATION],
        "http://files.example/new/x.txt"
    );
    let body = text(r).await;
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(lines[0], "5");
    assert_eq!(lines[1].len(), 44, "sha_b64");
    assert_eq!(lines[2].len(), 56, "sha512 truncated hex");
    assert_eq!(read(&t, "pub/new/x.txt"), "hello");

    // again: kept, the new one renamed (atlas and deploy rely on this)
    let r = send(&t, put("/new/x.txt?pw=alpw", "second")).await;
    let loc = r.headers()[header::LOCATION].to_str().unwrap().to_owned();
    assert!(loc.contains("/new/x-") && loc.ends_with(".txt"), "{loc}");
    assert_eq!(read(&t, "pub/new/x.txt"), "hello");
    // ?replace without delete permission: still renamed; with it: replaced
    let r = send(&t, put("/new/x.txt?replace&pw=alpw", "third")).await;
    assert_ne!(
        r.headers()[header::LOCATION],
        "http://files.example/new/x.txt"
    );
    let r = send(&t, put("/new/x.txt?replace&pw=bosspw", "fourth")).await;
    assert_eq!(
        r.headers()[header::LOCATION],
        "http://files.example/new/x.txt"
    );
    assert_eq!(read(&t, "pub/new/x.txt"), "fourth");

    // into a folder (curl -T file url/): a generated name
    let r = send(&t, put("/new/?pw=alpw", "anon")).await;
    let loc = r.headers()[header::LOCATION].to_str().unwrap().to_owned();
    assert!(loc.contains("/new/put-") && loc.ends_with(".bin"), "{loc}");
    // a write-only dot volume, like the deploy inbox
    let r = send(&t, put("/.drop/bundle.tar?pw=alpw", "tar")).await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(read(&t, "drop/bundle.tar"), "tar");
    // anonymous may not write
    assert_eq!(
        send(&t, put("/y.txt", "y")).await.status(),
        StatusCode::UNAUTHORIZED
    );
    // JSON reply
    let mut req = put("/j.txt?pw=alpw", "json");
    req.headers_mut()
        .insert(header::ACCEPT, "application/json".parse().unwrap());
    let j: serde_json::Value = serde_json::from_str(&text(send(&t, req).await).await).unwrap();
    assert_eq!(j["filesz"], 4);
    assert_eq!(j["fileurl"], "http://files.example/j.txt");
    // no partials anywhere
    let partials = walk(t.d.path())
        .into_iter()
        .filter(|p| p.ends_with(".PARTIAL"))
        .count();
    assert_eq!(partials, 0);
    t.ix.stop();
}

fn walk(p: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(p).unwrap().flatten() {
        if e.file_type().unwrap().is_dir() {
            out.extend(walk(&e.path()));
        } else {
            out.push(e.path().display().to_string());
        }
    }
    out
}

#[tokio::test]
async fn bput_mkdir_new_md() {
    let t = setup();
    let r = send(
        &t,
        form(
            "/up/?pw=alpw",
            &[
                ("act", None, "bput"),
                ("f", Some("one.txt"), "1"),
                ("f", Some("two.txt"), "22"),
            ],
        ),
    )
    .await;
    assert_eq!(r.status(), StatusCode::CREATED);
    let j: serde_json::Value = serde_json::from_str(&text(r).await).unwrap();
    assert_eq!(j["status"], "OK");
    assert_eq!(j["sz"], 3);
    assert_eq!(j["files"][1]["fn"], "two.txt");
    assert_eq!(read(&t, "pub/up/two.txt"), "22");

    let r = send(
        &t,
        form(
            "/up/?pw=alpw",
            &[("act", None, "mkdir"), ("name", None, "sub dir")],
        ),
    )
    .await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(r.headers()["x-new-dir"], "/up/sub%20dir");
    assert!(t.d.path().join("pub/up/sub dir").is_dir());
    let r = send(
        &t,
        form(
            "/up/?pw=alpw",
            &[("act", None, "mkdir"), ("name", None, "sub dir")],
        ),
    )
    .await;
    assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);
    let r = send(
        &t,
        form(
            "/up/?pw=alpw",
            &[("act", None, "mkdir"), ("name", None, "../esc")],
        ),
    )
    .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    let r = send(
        &t,
        form(
            "/up/?pw=alpw",
            &[("act", None, "new_md"), ("name", None, "n.md")],
        ),
    )
    .await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(r.headers()[header::LOCATION], "/up/n.md?edit");
    let r = send(
        &t,
        form(
            "/up/?pw=alpw",
            &[("act", None, "new_md"), ("name", None, "n.md")],
        ),
    )
    .await;
    assert_eq!(r.status(), StatusCode::CONFLICT);
    let r = send(
        &t,
        form(
            "/up/?pw=alpw",
            &[("act", None, "new_md"), ("name", None, "n.sh")],
        ),
    )
    .await;
    assert_eq!(
        r.status(),
        StatusCode::BAD_REQUEST,
        "only md without delete permission"
    );
    let r = send(&t, form("/up/?pw=alpw", &[("act", None, "nope")])).await;
    assert_eq!(r.status(), StatusCode::UNPROCESSABLE_ENTITY);
    t.ix.stop();
}

#[tokio::test]
async fn tput_saves_with_history_and_lock() {
    let t = setup();
    std::fs::write(t.d.path().join("pub/doc.md"), "v1").unwrap();
    let r = send(
        &t,
        form(
            "/doc.md?pw=alpw",
            &[
                ("act", None, "tput"),
                ("lastmod", None, "-1"),
                ("body", None, "v2"),
            ],
        ),
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
    let j: serde_json::Value = serde_json::from_str(&text(r).await).unwrap();
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["size"], 2);
    assert_eq!(read(&t, "pub/doc.md"), "v2");
    let lastmod = j["lastmod"].as_i64().unwrap();

    // a stale lastmod is refused with the server's
    let r = send(
        &t,
        form(
            "/doc.md?pw=alpw",
            &[
                ("act", None, "tput"),
                ("lastmod", None, "1000"),
                ("body", None, "v3"),
            ],
        ),
    )
    .await;
    let j: serde_json::Value = serde_json::from_str(&text(r).await).unwrap();
    assert_eq!(j["ok"], false);
    assert_eq!(j["lastmod"], lastmod);
    assert_eq!(read(&t, "pub/doc.md"), "v2");
    // the current one is accepted
    let r = send(
        &t,
        form(
            "/doc.md?pw=alpw",
            &[
                ("act", None, "tput"),
                ("lastmod", None, &lastmod.to_string()),
                ("body", None, "v3"),
            ],
        ),
    )
    .await;
    let j: serde_json::Value = serde_json::from_str(&text(r).await).unwrap();
    assert_eq!(j["ok"], true, "{j}");

    // both old versions kept in the hist folder, not next to the file
    let old: Vec<String> = walk(&t.d.path().join("hist"))
        .into_iter()
        .filter(|p| p.contains("/md/") && p.ends_with(".md"))
        .collect();
    assert_eq!(old.len(), 2, "{old:?}");
    assert!(!t.d.path().join("pub/.hist").exists());

    // a non-md file needs delete permission
    std::fs::write(t.d.path().join("pub/s.sh"), "x").unwrap();
    let r = send(
        &t,
        form(
            "/s.sh?pw=alpw",
            &[
                ("act", None, "tput"),
                ("lastmod", None, "-1"),
                ("body", None, "y"),
            ],
        ),
    )
    .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    t.ix.stop();
}

#[tokio::test]
async fn zip_of_a_selection() {
    let t = setup();
    let mut req = form("/?zip", &[("act", None, "zip"), ("files", None, "a.txt")]);
    req.headers_mut().remove(header::ACCEPT);
    let r = send(&t, req).await;
    assert_eq!(r.status(), StatusCode::OK);
    let b = r.into_body().collect().await.unwrap().to_bytes();
    let tmp = t.d.path().join("sel.zip");
    std::fs::write(&tmp, &b).unwrap();
    let names: Vec<String> = fp_archive::zls(std::fs::File::open(&tmp).unwrap())
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["a.txt"]);
    t.ix.stop();
}

fn post(uri: &str) -> Request<Body> {
    Request::post(uri).body(Body::empty()).unwrap()
}

fn post_json(uri: &str, body: &str) -> Request<Body> {
    Request::post(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap()
}

async fn json(t: &T, uri: &str) -> serde_json::Value {
    let r = send(t, Request::get(uri).body(Body::empty()).unwrap()).await;
    assert_eq!(r.status(), StatusCode::OK, "{uri}");
    serde_json::from_str(&text(r).await).unwrap()
}

#[tokio::test]
async fn move_copy_delete_unpost() {
    let t = setup();
    assert_eq!(
        send(&t, put("/m/f.txt?pw=alpw", "hello")).await.status(),
        StatusCode::CREATED
    );

    // move: r+m on the source, w on the target; the reply is upstream's "k"
    let r = send(&t, post("/m/f.txt?move=/m2/g.txt")).await;
    assert!(r.status().is_client_error(), "anonymous may not move");
    let r = send(&t, post("/m/f.txt?move=%2Fm2%2Fg%20h.txt&pw=alpw")).await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(text(r).await, "k");
    assert_eq!(read(&t, "pub/m2/g h.txt"), "hello");
    let r = send(&t, post("/pub/a.txt?move=/m2/g%20h.txt&pw=alpw")).await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND, "no such source");
    let r = send(&t, post("/a.txt?move=/m2/g%20h.txt&pw=alpw")).await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert!(text(r).await.contains("target file exists"));

    // ?ups lists al's own upload at its new place; ?ru masks it for others
    let v = json(&t, "/?ups&pw=alpw").await;
    assert_eq!(
        (v["nu"].as_u64(), v["nc"].as_u64()),
        (Some(0), Some(1)),
        "{v}"
    );
    assert_eq!(v["f"][0]["vp"], "/m2/g%20h.txt");
    assert_eq!(json(&t, "/?ups&filter=nomatch&pw=alpw").await["nc"], 0);
    assert_eq!(
        json(&t, "/?ups").await["nc"],
        0,
        "anonymous uploaded nothing"
    );
    let v = json(&t, "/?ru&j").await;
    let u = &v["ups"][0];
    assert_eq!(
        (u["ip"].as_str(), u["un"].as_str(), u["at"].as_i64()),
        (Some("(You)"), Some("(?)"), Some(0)),
        "{v}"
    );
    let v = json(&t, "/?ru&j&pw=bosspw").await;
    assert_eq!(v["ups"][0]["un"], "al", "admins see who");

    // delete needs d (al has none); unpost needs only w plus being the uploader
    let r = send(&t, post("/m2/g%20h.txt?delete&pw=alpw")).await;
    assert!(r.status().is_client_error());
    let r = send(&t, post_json("/?delete&unpost&lim=1", r#"["/m2/g h.txt"]"#)).await;
    assert_eq!(
        r.status(),
        StatusCode::UNAUTHORIZED,
        "unpost needs w; anonymous has only r"
    );
    let r = send(
        &t,
        post_json("/?delete&unpost&lim=1&pw=alpw", r#"["/m2/g h.txt"]"#),
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(text(r).await, "deleted 1 files (and 0/0 folders)");
    assert!(!t.d.path().join("pub/m2/g h.txt").exists());

    // copy, then a recursive delete
    let r = send(&t, post("/a.txt?copy=/c/sub/a.txt&pw=alpw")).await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(read(&t, "pub/c/sub/a.txt"), "a");
    assert_eq!(read(&t, "pub/a.txt"), "a");
    let r = send(&t, post("/c?delete&pw=bosspw")).await;
    assert_eq!(text(r).await, "deleted 1 files (and 2/2 folders)");
    let r = send(&t, post("/?delete&pw=bosspw")).await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST, "a volume root");
    assert!(t.d.path().join("pub/b.txt").exists());
    drop(t.ix);
}

#[tokio::test]
async fn search_by_hash_finds_stored_content() {
    let t = setup();
    assert_eq!(
        send(&t, put("/s/one.txt?pw=alpw", "hello")).await.status(),
        StatusCode::CREATED
    );
    assert_eq!(
        send(&t, put("/.drop/hid.txt?pw=alpw", "hello"))
            .await
            .status(),
        StatusCode::CREATED
    );
    // sha512("hello")[:33], as upstream's Python computes it
    let body = r#"{"name":"x.txt","size":5,"hash":["m3HSJL1i83hdltRq0-o9czGb-8KJDKra4t_3JRlnPKcj"],"srch":1}"#;
    let r = send(&t, post_json("/any/where/", body)).await;
    assert_eq!(r.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&text(r).await).unwrap();
    let rps: Vec<_> = v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["rp"].as_str().unwrap())
        .collect();
    assert_eq!(
        rps,
        ["s/one.txt"],
        "the write-only volume's copy stays hidden: {v}"
    );
    assert_eq!(v["hits"][0]["sz"], 5);

    // other content: no hits; a malformed hash: 400; an empty file: no hits
    let other =
        r#"{"name":"x","size":5,"hash":["AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"],"srch":1}"#;
    let v: serde_json::Value =
        serde_json::from_str(&text(send(&t, post_json("/", other)).await).await).unwrap();
    assert_eq!(v["hits"].as_array().unwrap().len(), 0);
    let r = send(
        &t,
        post_json("/", r#"{"name":"x","size":5,"hash":["nope"],"srch":1}"#),
    )
    .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let r = send(
        &t,
        post_json("/", r#"{"name":"x","size":0,"hash":[],"srch":1}"#),
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
}

/// [`send`] from another TCP peer, optionally with a client-IP header.
async fn send_from(t: &T, req: Request<Body>, peer: &str, xff: Option<&str>) -> Response {
    let mut req = req;
    if let Some(x) = xff {
        req.headers_mut()
            .insert("x-forwarded-for", x.parse().unwrap());
    }
    req.extensions_mut()
        .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    t.app.clone().oneshot(req).await.unwrap()
}

/// upstream's `bad_xff`: a client-IP header from a peer outside `xff-src` (here: loopback only)
/// means a misconfigured proxy, whose clients all share its IP. The IP-matched features are off
/// for such requests; the same peer without the header keeps them.
#[tokio::test]
async fn untrusted_forwarded_for_disables_ip_matched_features() {
    let t = setup();
    let peer = "10.0.0.5:4444";
    let r = send_from(&t, put("/u/f.txt?pw=alpw", "hi"), peer, None).await;
    assert_eq!(r.status(), StatusCode::CREATED);
    let ups = |xff| {
        let req = Request::get("/?ups&pw=alpw")
            .header(header::ACCEPT, "application/json")
            .body(Body::empty())
            .unwrap();
        send_from(&t, req, peer, xff)
    };
    let v: serde_json::Value = serde_json::from_str(&text(ups(None).await).await).unwrap();
    assert_eq!(v["nc"], 1, "direct: the upload is listed {v}");
    let v: serde_json::Value =
        serde_json::from_str(&text(ups(Some("1.2.3.4")).await).await).unwrap();
    assert_eq!(
        (v["nc"].as_u64(), v["noc"].as_u64()),
        (Some(0), Some(1)),
        "{v}"
    );

    let unpost = post_json("/?delete&unpost&pw=alpw", r#"["/u/f.txt"]"#);
    let r = send_from(&t, unpost, peer, Some("1.2.3.4")).await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        text(r).await.trim_end(),
        "the delete feature is disabled in server config"
    );
    assert!(t.d.path().join("pub/u/f.txt").exists());

    let panel = |xff| {
        let req = Request::get("/?h&pw=alpw")
            .header(header::HOST, "files.example")
            .body(Body::empty())
            .unwrap();
        send_from(&t, req, peer, xff)
    };
    assert!(
        text(panel(Some("1.2.3.4")).await)
            .await
            .contains("regarding your reverse-proxy config")
    );
    assert!(
        !text(panel(None).await)
            .await
            .contains("regarding your reverse-proxy config")
    );

    let unpost = post_json("/?delete&unpost&pw=alpw", r#"["/u/f.txt"]"#);
    let r = send_from(&t, unpost, peer, None).await;
    assert_eq!(r.status(), StatusCode::OK, "direct: unpost works");
    assert!(!t.d.path().join("pub/u/f.txt").exists());
    drop(t.ix);
}

/// A control character anywhere in a path (URL or `Destination`) is a 400 and creates nothing:
/// a newline would otherwise forge access-log lines and make folders that break shell tools.
#[tokio::test]
async fn control_characters_in_paths_are_refused() {
    let t = setup();
    for uri in [
        "/x%0Ay/f.txt?pw=alpw",
        "/x%1By/f.txt?pw=alpw",
        "/f%0D.txt?pw=alpw",
    ] {
        let r = send(&t, put(uri, "hi")).await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{uri}");
    }
    let made: Vec<String> = std::fs::read_dir(t.d.path().join("pub"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.chars().any(char::is_control))
        .collect();
    assert!(made.is_empty(), "{made:?}");
    assert_eq!(
        send(&t, put("/f.txt?pw=alpw", "hi")).await.status(),
        StatusCode::CREATED
    );
    let mv = Request::builder()
        .method("MOVE")
        .uri("/f.txt?pw=alpw")
        .header("destination", "/g%0Ah.txt")
        .body(Body::empty())
        .unwrap();
    let r = send(&t, mv).await;
    assert!(r.status().is_client_error(), "{}", r.status());
    assert!(t.d.path().join("pub/f.txt").exists());
    drop(t.ix);
}
