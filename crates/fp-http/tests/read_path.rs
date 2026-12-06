//! Phase 2 read path, end to end through the router: auth, `?ls`, `?tree`, `?b=u`, files
//! (Range, ETag), `h` volumes, containment, and the security defaults.

use std::net::SocketAddr;
use std::os::unix::fs::symlink;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use tower::ServiceExt;

const PROXY: &str = "10.89.2.1:5555";
const INTERNET: &str = "203.0.113.7:5555";

struct T {
    _d: tempfile::TempDir,
    app: axum::Router,
}

fn setup() -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for sub in [
        "root/sub", "root/ui", "dist", "priv", "deploy", "disk", "outside",
    ] {
        std::fs::create_dir_all(p.join(sub)).unwrap();
    }
    std::fs::write(p.join("root/a b.txt"), "0123456789").unwrap();
    std::fs::write(p.join("root/.hidden"), "h").unwrap();
    std::fs::write(p.join("root/evil.html"), "<script>alert(1)</script>").unwrap();
    std::fs::write(p.join("root/sub/c.md"), "# c").unwrap();
    std::fs::write(p.join("dist/index.html"), "<html>ui</html>").unwrap();
    std::fs::write(p.join("dist/page.html"), "<html>p</html>").unwrap();
    std::fs::write(p.join("outside/secret"), "s").unwrap();
    symlink("../outside/secret", p.join("root/escape")).unwrap();
    let cfg = format!(
        "[global]\n  xff-src: 10.89.2.1/32\n  idp-h-usr: Remote-User\n  idp-h-grp: Remote-Groups\n  name: Test\n\
         [accounts]\n  admin: s3cret\n[groups]\n  admin: admin\n\
         [/]\n  {r}/root\n  accs:\n    rwmdh: @user\n    A: @admin\n  flags:\n    unlist: ^ui/?$\n\
         [/priv]\n  {r}/priv\n  accs:\n    A: @admin\n\
         [/.deploy]\n  {r}/deploy\n  accs:\n    w: @admin\n\
         [/ui]\n  {r}/dist\n  accs:\n    h: *\n\
         [/disk]\n  {r}/disk\n  accs:\n    rwmd: @user\n",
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

struct R {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: String,
}

impl R {
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.body))
    }
    fn h(&self, k: header::HeaderName) -> &str {
        self.headers
            .get(k)
            .map(|v| v.to_str().unwrap())
            .unwrap_or("")
    }
}

async fn send(t: &T, peer: &str, uri: &str, hdrs: &[(&str, &str)]) -> R {
    let mut b = Request::get(uri);
    for (k, v) in hdrs {
        b = b.header(*k, *v);
    }
    let mut req = b.body(Body::empty()).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body =
        String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned();
    R {
        status,
        headers,
        body,
    }
}

const USER: &[(&str, &str)] = &[("remote-user", "alice"), ("remote-groups", "user")];
const ADMIN: &[(&str, &str)] = &[("remote-user", "boss"), ("remote-groups", "user|admin")];

fn names(v: &serde_json::Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn ls_has_names_hrefs_and_mounts() {
    let t = setup();
    let r = send(&t, PROXY, "/?ls", USER).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let j = r.json();
    // `ui` is unlisted, `priv`/`.deploy` are invisible to alice, `.hidden` needs `.` + `dots`.
    assert_eq!(names(&j, "dirs"), ["disk", "sub"]);
    assert_eq!(names(&j, "files"), ["a b.txt", "evil.html"]);
    let f = &j["files"][0];
    assert_eq!(f["href"], "a%20b.txt");
    assert_eq!(f["sz"], 10);
    assert_eq!(f["ext"], "txt");
    assert!(f["dt"].as_str().unwrap().len() == 19 && f["ts"].as_i64().unwrap() > 0);
    assert_eq!(j["dirs"][1]["href"], "sub/");
    assert_eq!(j["acct"], "alice");
    assert_eq!(
        j["perms"],
        serde_json::json!(["read", "write", "move", "delete", "get"])
    );
    assert_eq!(j["cfg"]["u2sz"], "64,96");
    let inf = j["srvinf"].as_str().unwrap();
    assert!(
        inf.starts_with("Test</span> // <span>") && inf.contains(" free of "),
        "{inf}"
    );
}

#[tokio::test]
async fn ls_dots_and_admin_view() {
    let t = setup();
    let j = send(&t, PROXY, "/?ls&dots", ADMIN).await.json();
    assert_eq!(
        names(&j, "dirs"),
        ["disk", "priv", "sub"],
        ".deploy needs `.`; admin has only `w` there"
    );
    assert_eq!(names(&j, "files"), [".hidden", "a b.txt", "evil.html"]);
    let j = send(&t, PROXY, "/?ls&dots", USER).await.json();
    assert!(
        !names(&j, "files").contains(&".hidden".to_string()),
        "dots without `.` perm"
    );
}

#[tokio::test]
async fn auth_errors_are_typed() {
    let t = setup();
    let r = send(&t, INTERNET, "/?ls", &[]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.json()["status"], 401);
    let r = send(&t, INTERNET, "/?ls&pw=wrong", &[]).await;
    assert_eq!(
        r.status,
        StatusCode::UNAUTHORIZED,
        "a wrong ?pw= is not a silent anonymous 200"
    );
    let r = send(&t, INTERNET, "/?ls&pw=s3cret", &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.h(header::SET_COOKIE).is_empty(),
        "API calls get no session cookie"
    );
    // IdP headers from the internet are ignored.
    assert_eq!(
        send(&t, INTERNET, "/?ls", USER).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn browser_password_login_becomes_a_session() {
    let t = setup();
    let r = send(
        &t,
        INTERNET,
        "/?pw=s3cret",
        &[("sec-fetch-dest", "document")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let c = r.h(header::SET_COOKIE).to_owned();
    assert!(
        c.starts_with("cppwd=fps_") && c.contains("HttpOnly") && !c.contains("s3cret"),
        "{c}"
    );
    let cookie = c.split(';').next().unwrap();
    let r = send(&t, INTERNET, "/?ls", &[("cookie", cookie)]).await;
    assert_eq!(r.json()["acct"], "admin");
    // An upstream-style password cookie is cleared, not honoured.
    let r = send(&t, INTERNET, "/?ls", &[("cookie", "cppwd=s3cret")]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(r.h(header::SET_COOKIE).contains("Max-Age=0"));
}

#[tokio::test]
async fn files_ranges_and_conditionals() {
    let t = setup();
    let r = send(&t, PROXY, "/a%20b.txt", USER).await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "0123456789"));
    assert_eq!(r.h(header::CONTENT_TYPE), "text/plain; charset=utf-8");
    assert_eq!(r.h(header::X_CONTENT_TYPE_OPTIONS), "nosniff");
    let etag = r.h(header::ETAG).to_owned();

    let r = send(
        &t,
        PROXY,
        "/a%20b.txt",
        &[USER[0], USER[1], ("range", "bytes=-3")],
    )
    .await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (StatusCode::PARTIAL_CONTENT, "789")
    );
    assert_eq!(r.h(header::CONTENT_RANGE), "bytes 7-9/10");
    let r = send(
        &t,
        PROXY,
        "/a%20b.txt",
        &[USER[0], USER[1], ("range", "bytes=2-4")],
    )
    .await;
    assert_eq!(r.body, "234");
    let r = send(
        &t,
        PROXY,
        "/a%20b.txt",
        &[USER[0], USER[1], ("range", "bytes=10-")],
    )
    .await;
    assert_eq!(r.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(r.h(header::CONTENT_RANGE), "bytes */10");
    let r = send(
        &t,
        PROXY,
        "/a%20b.txt",
        &[USER[0], USER[1], ("if-none-match", &etag)],
    )
    .await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::NOT_MODIFIED, ""));
    assert!(r.headers.get(header::CONNECTION).is_none());
    // the control panel's per-client workarounds (cookies): k304 closes after a 304, no304 never 304s
    let k = send(
        &t,
        PROXY,
        "/a%20b.txt",
        &[
            USER[0],
            USER[1],
            ("if-none-match", &etag),
            ("cookie", "k304=y"),
        ],
    )
    .await;
    assert_eq!(
        (k.status, k.h(header::CONNECTION)),
        (StatusCode::NOT_MODIFIED, "close")
    );
    let n = send(
        &t,
        PROXY,
        "/a%20b.txt",
        &[
            USER[0],
            USER[1],
            ("if-none-match", &etag),
            ("cookie", "no304=y"),
        ],
    )
    .await;
    assert_eq!((n.status, n.body.as_str()), (StatusCode::OK, "0123456789"));
    let s = send(&t, PROXY, "/?setck=no304=y&cc", &[USER[0], USER[1]]).await;
    assert_eq!(
        (s.status, s.h(header::LOCATION)),
        (StatusCode::FOUND, "/?h#cc")
    );
    assert!(
        s.h(header::SET_COOKIE)
            .starts_with("no304=y; Path=/; Max-Age=")
    );
    let r = send(
        &t,
        PROXY,
        "/a%20b.txt",
        &[
            USER[0],
            USER[1],
            ("range", "bytes=0-1"),
            ("if-range", "\"stale\""),
        ],
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "a stale If-Range gets the whole file"
    );

    let r = send(&t, PROXY, "/sub/c.md?dl", USER).await;
    assert_eq!(
        r.h(header::CONTENT_DISPOSITION),
        "attachment; filename=\"c.md\"; filename*=UTF-8''c.md"
    );
}

#[tokio::test]
async fn uploaded_html_is_not_active_content() {
    let t = setup();
    let r = send(&t, PROXY, "/evil.html", USER).await;
    assert_eq!(r.h(header::CONTENT_TYPE), "text/plain; charset=utf-8");
    // Any XML type is a document that can run script (XHTML-namespace <script>), not only SVG.
    let rss = r#"<rss><script xmlns="http://www.w3.org/1999/xhtml">alert(1)</script></rss>"#;
    std::fs::write(t._d.path().join("root/evil.rss"), rss).unwrap();
    let r = send(&t, PROXY, "/evil.rss", USER).await;
    assert_eq!(r.h(header::CONTENT_TYPE), "text/plain; charset=utf-8");
    // The /ui volume (h for everyone, no w anywhere) is a static site: real HTML.
    let r = send(&t, INTERNET, "/ui/page.html", &[]).await;
    assert_eq!(r.h(header::CONTENT_TYPE), "text/html; charset=utf-8");
}

#[tokio::test]
async fn h_volume_serves_index_and_still_answers_ls() {
    let t = setup();
    let r = send(&t, INTERNET, "/ui/", &[]).await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (StatusCode::OK, "<html>ui</html>")
    );
    let r = send(&t, INTERNET, "/ui/?ls", &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let j = r.json();
    assert_eq!(j["perms"], serde_json::json!(["get"]));
    assert!(
        j["files"].as_array().unwrap().is_empty(),
        "h without r lists nothing"
    );
}

#[tokio::test]
async fn private_volumes_and_escapes_look_missing() {
    let t = setup();
    assert_eq!(
        send(&t, PROXY, "/priv/", USER).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&t, PROXY, "/.deploy/x", USER).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&t, PROXY, "/.hidden", USER).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&t, PROXY, "/escape", ADMIN).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&t, PROXY, "/%2e%2e/%2e%2e/outside/secret", ADMIN)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    // The write-only inbox: admin may not read it back.
    std::fs::write(t._d.path().join("deploy/bundle"), "x").unwrap();
    assert_eq!(
        send(&t, PROXY, "/.deploy/bundle", ADMIN).await.status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn folders_redirect_only_for_browsers() {
    let t = setup();
    let r = send(&t, PROXY, "/sub?b=u", USER).await;
    assert_eq!(r.status, StatusCode::FOUND);
    assert_eq!(r.h(header::LOCATION), "/sub/?b=u");
    let r = send(&t, PROXY, "/sub?ls", USER).await;
    assert_eq!(r.status, StatusCode::OK, "API calls never get a redirect");
}

#[tokio::test]
async fn basic_listing_and_tree() {
    let t = setup();
    let r = send(&t, PROXY, "/?b=u", USER).await;
    assert!(
        r.body.contains("<a href=\"a%20b.txt\">a b.txt</a>"),
        "{}",
        r.body
    );
    assert!(r.body.contains("<a href=\"sub/\">sub/</a>"));
    let j = send(&t, PROXY, "/sub/?tree=", USER).await.json();
    assert_eq!(j["a"], serde_json::json!(["disk", "ui"]), "{j}");
    assert_eq!(j["ksub"]["a"], serde_json::json!([]));
}

#[tokio::test]
async fn archives_and_zip_browsing() {
    let t = setup();
    let r = send(&t, PROXY, "/sub/?zip", USER).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.h(header::CONTENT_TYPE), "application/zip");
    assert_eq!(
        r.h(header::CONTENT_DISPOSITION),
        "attachment; filename=\"sub.zip\"; filename*=UTF-8''sub.zip"
    );
    assert!(r.body.starts_with("PK") && r.body.contains("c.md"));
    let r = send(&t, PROXY, "/?tar", USER).await;
    assert!(
        r.body.contains("a b.txt") && !r.body.contains(".hidden"),
        "no dotfiles for alice"
    );
    assert_eq!(
        send(&t, INTERNET, "/ui/?zip", &[]).await.status,
        StatusCode::UNAUTHORIZED,
        "h is not r"
    );

    // A cbz inside the volume.
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tiny.cbz"),
        t._d.path().join("root/tiny.cbz"),
    )
    .unwrap();
    let j = send(&t, PROXY, "/tiny.cbz?zls", USER).await.json();
    assert_eq!(j[0]["fn"], "p1.txt");
    let r = send(&t, PROXY, "/tiny.cbz?zget=p1.txt", USER).await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "page one"));
    assert_eq!(
        send(&t, PROXY, "/tiny.cbz?zget=nope", USER).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&t, PROXY, "/a%20b.txt?zls", USER).await.status,
        StatusCode::NOT_FOUND
    );
}

/// `?ls=t`/`?ls=v` and the curl default (byte-level parity is in tests/diff/differential.py).
#[tokio::test]
async fn text_listings_for_scripts_and_terminals() {
    let t = setup();
    let r = send(&t, PROXY, "/sub/?ls=t", USER).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.h(header::CONTENT_TYPE), "text/plain; charset=utf-8");
    let lines: Vec<&str> = r.body.lines().collect();
    assert_eq!(
        lines[..2],
        [
            "# acct: alice",
            "# perms: ['read', 'write', 'move', 'delete', 'get']",
        ]
    );
    assert!(
        lines[2].starts_with("# srvinf: Test // ") && lines[2].contains(" free of "),
        "{lines:?}"
    );
    assert!(lines[3].ends_with("  3  c.md"), "{lines:?}");
    assert_eq!(lines.len(), 4);

    let curl = [USER, &[("user-agent", "curl/8.9.1")][..]].concat();
    let r = send(&t, PROXY, "/sub/", &curl).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.body.contains("\x1b[0;7;36m") && r.body.ends_with(" c.md\n\x1b[0m"),
        "{:?}",
        r.body
    );

    let browser = [USER, &[("user-agent", "Mozilla/5.0")][..]].concat();
    let r = send(&t, PROXY, "/sub/", &browser).await;
    assert!(r.h(header::CONTENT_TYPE).starts_with("text/html"));
}
