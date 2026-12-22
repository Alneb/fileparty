//! WebDAV through the router (PROPFIND, MKCOL, MOVE/COPY with Overwrite, LOCK/UNLOCK,
//! the PUT-replace policy, DELETE, the 401 challenge).

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use base64::Engine;
use http_body_util::BodyExt;
use tower::ServiceExt;

struct T {
    d: tempfile::TempDir,
    app: axum::Router,
    _ix: fp_db::Indexer,
}

fn setup() -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for dir in ["pub/sub", "priv"] {
        std::fs::create_dir_all(p.join(dir)).unwrap();
    }
    std::fs::write(p.join("pub/a.txt"), "a").unwrap();
    std::fs::write(p.join("pub/b.txt"), "bb").unwrap();
    std::fs::write(p.join("pub/.hidden"), "h").unwrap();
    std::fs::write(p.join("pub/sub/c.txt"), "ccc").unwrap();
    std::fs::write(p.join("priv/p.txt"), "p").unwrap();
    // al: read/write/move (no delete); boss: everything. /priv asks anonymous DAV clients to sign in.
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {r}/hist\n[accounts]\n  al: alpw\n  boss: bosspw\n\
         [/]\n  {r}/pub\n  accs:\n    r: *\n    rwm: al\n    rwmd.: boss\n\
         [/priv]\n  {r}/priv\n  accs:\n    r: *\n    rwmd: boss\n  flags:\n    davauth\n",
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
        _ix: ix,
    }
}

impl T {
    fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.d.path().join(rel)).ok()
    }
}

/// A request builder: method, uri, optional `user:pw`.
fn req(method: &str, uri: &str, who: Option<&str>) -> axum::http::request::Builder {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "files.example");
    if let Some(w) = who {
        let v = base64::engine::general_purpose::STANDARD.encode(w);
        b = b.header(header::AUTHORIZATION, format!("Basic {v}"));
    }
    b
}

async fn send(t: &T, r: axum::http::request::Builder, body: &str) -> Response {
    let mut r = r.body(Body::from(body.to_owned())).unwrap();
    r.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()));
    t.app.clone().oneshot(r).await.unwrap()
}

async fn text(r: Response) -> String {
    String::from_utf8_lossy(&r.into_body().collect().await.unwrap().to_bytes()).into_owned()
}

const AL: Option<&str> = Some("al:alpw");
const BOSS: Option<&str> = Some("boss:bosspw");

#[tokio::test]
async fn options_and_propfind() {
    let t = setup();
    let r = send(&t, req("OPTIONS", "/", None), "").await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.headers()["dav"], "1, 2");
    assert!(r.headers()["allow"].to_str().unwrap().contains("PROPFIND"));

    // anonymous, Depth 1: files and folders, no dotfile, the mount point
    let r = send(&t, req("PROPFIND", "/", None).header("depth", "1"), "").await;
    assert_eq!(r.status(), StatusCode::MULTI_STATUS);
    let x = text(r).await;
    for want in [
        "<D:href>/</D:href>",
        "<D:href>/a.txt</D:href>",
        "<D:href>/sub/</D:href>",
        "<D:href>/priv/</D:href>",
    ] {
        assert!(x.contains(want), "{want} missing: {x}");
    }
    assert!(!x.contains(".hidden"), "{x}");
    assert!(
        x.contains("<D:getcontentlength>2</D:getcontentlength>"),
        "{x}"
    );
    // boss has `.`
    let x = text(send(&t, req("PROPFIND", "/", BOSS).header("depth", "1"), "").await).await;
    assert!(x.contains("/.hidden</D:href>"), "{x}");

    // named properties: the rest come back 404
    let body = r#"<?xml version="1.0"?><propfind xmlns="DAV:"><prop><getetag/><quota-available-bytes/><foo xmlns="urn:x"/></prop></propfind>"#;
    let x = text(
        send(
            &t,
            req("PROPFIND", "/a.txt", None).header("depth", "0"),
            body,
        )
        .await,
    )
    .await;
    assert!(x.contains("<D:getetag>&quot;"), "{x}");
    assert!(x.contains("HTTP/1.1 404 Not Found"), "{x}");
    // quota for a writer
    let x = text(send(&t, req("PROPFIND", "/", AL).header("depth", "0"), body).await).await;
    assert!(x.contains("<D:quota-available-bytes>"), "{x}");

    // Depth: infinity is refused with the RFC's condition element
    let r = send(&t, req("PROPFIND", "/", None), "").await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    assert!(text(r).await.contains("propfind-finite-depth"));
    // a DTD is refused
    let evil = r#"<!DOCTYPE x [<!ENTITY a "b">]><propfind xmlns="DAV:"><allprop/></propfind>"#;
    let r = send(&t, req("PROPFIND", "/", None).header("depth", "0"), evil).await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // davauth: anonymous gets a challenge although it may read; browsers never see one
    let r = send(&t, req("PROPFIND", "/priv/", None).header("depth", "1"), "").await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    assert!(
        r.headers()["www-authenticate"]
            .to_str()
            .unwrap()
            .starts_with("Basic")
    );
    let r = send(
        &t,
        req("PROPFIND", "/priv/", None)
            .header("depth", "1")
            .header("sec-fetch-mode", "cors"),
        "",
    )
    .await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    assert!(!r.headers().contains_key("www-authenticate"));
    let r = send(&t, req("PROPFIND", "/priv/", BOSS).header("depth", "1"), "").await;
    assert_eq!(r.status(), StatusCode::MULTI_STATUS);
    assert!(text(r).await.contains("/priv/p.txt"));
}

#[tokio::test]
async fn mkcol_move_copy_delete() {
    let t = setup();
    assert_eq!(
        send(&t, req("MKCOL", "/new", None), "").await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&t, req("MKCOL", "/new", AL), "").await.status(),
        StatusCode::CREATED
    );
    assert!(t.d.path().join("pub/new").is_dir());
    assert_eq!(
        send(&t, req("MKCOL", "/new", AL), "").await.status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
        send(&t, req("MKCOL", "/no/such/x", AL), "").await.status(),
        StatusCode::CONFLICT
    );

    // MOVE with Dolphin's webdav:// destination
    let r = send(
        &t,
        req("MOVE", "/a.txt", AL).header("destination", "webdav://files.example/new/a%202.txt"),
        "",
    )
    .await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(t.read("pub/new/a 2.txt").as_deref(), Some("a"));
    // onto an existing file: Overwrite F → 412; al cannot delete → 403; boss replaces → 204
    let mv_b = |who| req("MOVE", "/new/a%202.txt", who).header("destination", "/b.txt");
    assert_eq!(
        send(&t, mv_b(AL).header("overwrite", "F"), "")
            .await
            .status(),
        StatusCode::PRECONDITION_FAILED
    );
    assert_eq!(send(&t, mv_b(AL), "").await.status(), StatusCode::FORBIDDEN);
    assert_eq!(t.read("pub/b.txt").as_deref(), Some("bb"));
    assert_eq!(
        send(&t, mv_b(BOSS), "").await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(t.read("pub/b.txt").as_deref(), Some("a"));
    assert!(t.read("pub/new/a 2.txt").is_none());

    // COPY a folder; onto itself is refused; out of the volume tree is a bad path
    let r = send(
        &t,
        req("COPY", "/sub/", AL).header("destination", "http://x/sub2/"),
        "",
    )
    .await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(t.read("pub/sub2/c.txt").as_deref(), Some("ccc"));
    let r = send(
        &t,
        req("COPY", "/sub/c.txt", BOSS).header("destination", "/sub/c.txt"),
        "",
    )
    .await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    // `..` cannot climb out: the path is normalised inside the URL space (here: /etc/x in the
    // root volume, whose folder does not exist)
    let r = send(
        &t,
        req("MOVE", "/sub/c.txt", AL).header("destination", "/../../etc/x"),
        "",
    )
    .await;
    assert_eq!(r.status(), StatusCode::CONFLICT);
    assert_eq!(t.read("pub/sub/c.txt").as_deref(), Some("ccc"));
    assert_eq!(
        send(&t, req("COPY", "/sub/c.txt", AL), "").await.status(),
        StatusCode::BAD_REQUEST
    );
    // into a volume al cannot write
    let r = send(
        &t,
        req("COPY", "/sub/c.txt", AL).header("destination", "/priv/c.txt"),
        "",
    )
    .await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // DELETE needs d
    let r = send(&t, req("DELETE", "/sub2/", None), "").await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    assert!(r.headers().contains_key("www-authenticate"));
    assert_eq!(
        send(&t, req("DELETE", "/sub2/", AL), "").await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&t, req("DELETE", "/sub2/", BOSS), "").await.status(),
        StatusCode::NO_CONTENT
    );
    assert!(!t.d.path().join("pub/sub2").exists());

    // PROPPATCH: answered, nothing stored
    let pp = r#"<D:propertyupdate xmlns:D="DAV:"><D:set><D:prop><D:displayname>x</D:displayname></D:prop></D:set></D:propertyupdate>"#;
    let r = send(&t, req("PROPPATCH", "/b.txt", AL), pp).await;
    assert_eq!(r.status(), StatusCode::MULTI_STATUS);
    assert!(text(r).await.contains("403 Forbidden"));
}

#[tokio::test]
async fn locks_and_put_policy() {
    let t = setup();
    let body = r#"<?xml version="1.0"?><D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype><D:owner><D:href>al</D:href></D:owner></D:lockinfo>"#;
    let r = send(
        &t,
        req("LOCK", "/b.txt", AL)
            .header("timeout", "Second-600")
            .header("depth", "0"),
        body,
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
    let tok = r.headers()["lock-token"]
        .to_str()
        .unwrap()
        .trim_matches(['<', '>'])
        .to_owned();
    let x = text(r).await;
    assert!(
        x.contains(&tok) && x.contains("<D:href>al</D:href>") && x.contains("Second-"),
        "{x}"
    );

    // someone else: blocked (423 with the lock root), also for a second lock and a delete
    let put_b = |who| req("PUT", "/b.txt", who).header(header::CONTENT_LENGTH, 3);
    let r = send(&t, put_b(BOSS), "new").await;
    assert_eq!(r.status(), StatusCode::LOCKED);
    assert!(text(r).await.contains("<D:href>/b.txt</D:href>"));
    assert_eq!(
        send(&t, req("LOCK", "/b.txt", BOSS), body).await.status(),
        StatusCode::LOCKED
    );
    assert_eq!(
        send(&t, req("DELETE", "/b.txt", BOSS), "").await.status(),
        StatusCode::LOCKED
    );
    // ... unless they present the token: then the PUT replaces (a lock-aware client)
    let r = send(&t, put_b(BOSS).header("if", format!("(<{tok}>)")), "new").await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(t.read("pub/b.txt").as_deref(), Some("new"));
    // the holder writes without the header; al has no `d`, so the old file stays
    let r = send(&t, put_b(AL), "al!").await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(t.read("pub/b.txt").as_deref(), Some("new"));

    // lockdiscovery shows the lock
    let pf = r#"<propfind xmlns="DAV:"><prop><lockdiscovery/></prop></propfind>"#;
    let x = text(send(&t, req("PROPFIND", "/b.txt", None).header("depth", "0"), pf).await).await;
    assert!(x.contains(&tok), "{x}");

    // refresh, then unlock (wrong token → 409)
    let r = send(
        &t,
        req("LOCK", "/b.txt", AL).header("if", format!("(<{tok}>)")),
        "",
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
    let r = send(
        &t,
        req("UNLOCK", "/b.txt", AL).header("lock-token", "<urn:uuid:nope>"),
        "",
    )
    .await;
    assert_eq!(r.status(), StatusCode::CONFLICT);
    let r = send(
        &t,
        req("UNLOCK", "/b.txt", AL).header("lock-token", format!("<{tok}>")),
        "",
    )
    .await;
    assert_eq!(r.status(), StatusCode::NO_CONTENT);

    // without a lock, a plain PUT keeps the existing file (clients rely on it), X-OC-Mtime replaces
    let r = send(&t, put_b(BOSS), "one").await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(t.read("pub/b.txt").as_deref(), Some("new"));
    let r = send(&t, put_b(BOSS).header("x-oc-mtime", "1700000000"), "two").await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(t.read("pub/b.txt").as_deref(), Some("two"));

    // locking a missing name creates an empty file
    let r = send(&t, req("LOCK", "/fresh.txt", AL), body).await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(t.read("pub/fresh.txt").as_deref(), Some(""));
    // a lock on a folder (depth infinity) covers what is inside
    let r = send(&t, req("LOCK", "/sub/", AL), body).await;
    assert_eq!(r.status(), StatusCode::OK);
    let r = send(
        &t,
        req("PUT", "/sub/d.txt", BOSS).header(header::CONTENT_LENGTH, 1),
        "d",
    )
    .await;
    assert_eq!(r.status(), StatusCode::LOCKED);
    let r = send(&t, req("MKCOL", "/sub/x", BOSS), "").await;
    assert_eq!(r.status(), StatusCode::LOCKED);
}

/// A *depth-0* lock on a collection does not cover its members, but it still locks the collection's
/// membership: another principal may not add or remove an internal member without the token.
#[tokio::test]
async fn depth0_collection_lock_guards_membership() {
    let t = setup();
    let lockinfo = r#"<?xml version="1.0"?><D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype><D:owner><D:href>boss</D:href></D:owner></D:lockinfo>"#;
    // boss takes a depth-0 lock on the folder /sub (its members stay unlocked)
    let r = send(
        &t,
        req("LOCK", "/sub/", BOSS)
            .header("timeout", "Second-600")
            .header("depth", "0"),
        lockinfo,
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
    let tok = r.headers()["lock-token"]
        .to_str()
        .unwrap()
        .trim_matches(['<', '>'])
        .to_owned();

    // al may write in /sub, but adding a new member now needs the folder's lock token
    let put_new = || req("PUT", "/sub/new.txt", AL).header(header::CONTENT_LENGTH, 1);
    assert_eq!(send(&t, put_new(), "x").await.status(), StatusCode::LOCKED);
    assert_eq!(
        send(&t, req("MKCOL", "/sub/d2", AL), "").await.status(),
        StatusCode::LOCKED
    );
    // removing a member (MOVE out) is a membership change too; al may move, but not past the lock
    assert_eq!(
        send(
            &t,
            req("MOVE", "/sub/c.txt", AL).header("destination", "/moved.txt"),
            ""
        )
        .await
        .status(),
        StatusCode::LOCKED
    );

    // a plain content overwrite of an existing member is NOT a membership change: still allowed
    let r = send(
        &t,
        req("PUT", "/sub/c.txt", AL).header(header::CONTENT_LENGTH, 2),
        "yo",
    )
    .await;
    assert_eq!(r.status(), StatusCode::CREATED);

    // the lock holder, presenting the token, may change membership
    let r = send(&t, put_new().header("if", format!("(<{tok}>)")), "x").await;
    assert_eq!(r.status(), StatusCode::CREATED);
    assert_eq!(t.read("pub/sub/new.txt").as_deref(), Some("x"));
}
