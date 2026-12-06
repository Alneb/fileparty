//! Session 008: share visitors (docs/REFACTOR-shares-path.md, SECURITY §51–55). Everything a
//! share link needs is under `/share/`; management is refused there; visitors are anonymous
//! whatever they carry; share passwords are throttled and remembered in a per-share cookie;
//! answers carry strict headers; new keys must be strong, old ones keep working.

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

struct T {
    _d: tempfile::TempDir,
    app: axum::Router,
}

/// `/` = root/ (al `rwmd`); share passwords limited to 3 per IP (`shr-pw-ip`); new shares live
/// at most a day (`shr-exp-max`). `old` is a share as imported from upstream: a 3-letter key.
fn setup() -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("root/docs/sub")).unwrap();
    std::fs::write(p.join("root/docs/a.txt"), "a").unwrap();
    std::fs::write(p.join("root/docs/page.html"), "<script>alert(1)</script>").unwrap();
    std::fs::write(
        p.join("root/docs/pic.svg"),
        "<svg xmlns='http://www.w3.org/2000/svg'/>",
    )
    .unwrap();
    let cfg = format!(
        "[global]\n  hist: {r}/hist\n  shr: /share\n  ban-pw: no\n  shr-pw-ip: 3,10\n  shr-exp-max: 1440\n\
         [accounts]\n  al: alpw\n\
         [/]\n  {r}/root\n  accs:\n    rwmd: al\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let db = fp_db::shares::ShareDb::open(&p.join("hist/fileparty-shares.db")).unwrap();
    assert!(
        db.insert(&fp_vfs::Share {
            key: fp_vfs::ShareKey::new("old").unwrap(),
            src: fp_vfs::VPath::parse("docs").unwrap(),
            files: None,
            perms: fp_vfs::Perms::READ | fp_vfs::Perms::GET,
            pw: None,
            owner: fp_vfs::UserName::new("al").unwrap(),
            owner_groups: Default::default(),
            created: 0,
            expires: None,
        })
        .unwrap()
    );
    let state = fp_http::AppState::new(snap).with_share_db(db).unwrap();
    T {
        _d: d,
        app: fp_http::router(state),
    }
}

async fn send_from(t: &T, ip: &str, mut req: Request<Body>) -> Response {
    req.extensions_mut().insert(ConnectInfo(
        format!("{ip}:5555").parse::<SocketAddr>().unwrap(),
    ));
    t.app.clone().oneshot(req).await.unwrap()
}

async fn send(t: &T, req: Request<Body>) -> Response {
    send_from(t, "127.0.0.1", req).await
}

async fn body(r: Response) -> String {
    String::from_utf8_lossy(&r.into_body().collect().await.unwrap().to_bytes()).into_owned()
}

fn req(method: &str, uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "files.example")
}

fn get(uri: &str) -> Request<Body> {
    req("GET", uri).body(Body::empty()).unwrap()
}

/// A browser navigation (the server answers it with the app where it can).
fn nav(uri: &str) -> Request<Body> {
    req("GET", uri)
        .header("sec-fetch-mode", "navigate")
        .header("sec-fetch-dest", "document")
        .header(header::ACCEPT, "text/html")
        .body(Body::empty())
        .unwrap()
}

async fn create(t: &T, j: Value) -> (StatusCode, String) {
    let r = send(
        t,
        req("POST", "/?share&pw=alpw")
            .header(header::CONTENT_TYPE, "text/plain")
            .header(header::ACCEPT, "application/json")
            .body(Body::from(j.to_string()))
            .unwrap(),
    )
    .await;
    (r.status(), body(r).await)
}

fn hdr<'a>(h: &'a HeaderMap, k: &str) -> &'a str {
    h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("")
}

/// The share's `fp_s_<key>` cookie from a response, as `name=value`.
fn unlock_cookie(r: &Response, key: &str) -> Option<String> {
    r.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|c| c.starts_with(&format!("fp_s_{key}=")))
        .map(str::to_owned)
}

#[tokio::test]
async fn management_is_refused_under_the_share_prefix() {
    let t = setup();
    let (s, b) = create(
        &t,
        json!({"k": "open-share-0001", "vp": ["/docs/"], "perms": ["read"]}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    for uri in [
        "/share/open-share-0001/?h",
        "/share/open-share-0001/?h&j",
        "/share/open-share-0001/?shares",
        "/share/open-share-0001/?ups",
        "/share/open-share-0001/?ru",
        "/share/open-share-0001/?dls",
        "/share/open-share-0001/?scan",
        "/share/open-share-0001/?stack",
        "/share/open-share-0001/?reload=cfg",
        "/share/open-share-0001/?setck=k304=y",
        "/share/open-share-0001/a.txt?wopi",
        "/share/?h",
    ] {
        let r = send(
            &t,
            req("GET", uri)
                .header(header::ACCEPT, "application/json")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{uri}");
        let j: Value = serde_json::from_str(&body(r).await).unwrap();
        assert_eq!(j["error"], "not available through a share link", "{uri}");
    }
    for uri in [
        "/share/open-share-0001/?share&pw=alpw",
        "/share/open-share-0001/?eshare=rm&skey=open-share-0001&pw=alpw",
        "/share/open-share-0001/?smsg=hi",
    ] {
        let r = send(
            &t,
            req("POST", uri)
                .header(header::CONTENT_TYPE, "text/plain")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{uri}");
    }
    // the account forms of the multipart POST
    for act in ["login", "logout", "chpw"] {
        let form = format!(
            "--b\r\nContent-Disposition: form-data; name=\"act\"\r\n\r\n{act}\r\n--b--\r\n"
        );
        let r = send(
            &t,
            req("POST", "/share/open-share-0001/")
                .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
                .body(Body::from(form))
                .unwrap(),
        )
        .await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "act={act}");
    }
    // the share itself still works, and still exists
    let r = send(&t, get("/share/open-share-0001/a.txt")).await;
    assert_eq!(body(r).await, "a");
    let r = send(&t, get("/?shares&pw=alpw")).await;
    assert!(body(r).await.contains("open-share-0001"));
}

#[tokio::test]
async fn share_visitors_are_anonymous() {
    let t = setup();
    let (s, b) = create(
        &t,
        json!({"k": "read-only-0001", "vp": ["/docs/"], "perms": ["read"]}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    // al may write in /docs, but through a read-only share her password changes nothing
    let r = send(
        &t,
        req("PUT", "/share/read-only-0001/new.txt?pw=alpw")
            .header(header::CONTENT_LENGTH, 1)
            .body(Body::from("x"))
            .unwrap(),
    )
    .await;
    assert!(r.status().is_client_error(), "{}", r.status());
    let r = send(
        &t,
        req("PUT", "/share/read-only-0001/new.txt")
            .header(header::AUTHORIZATION, "Basic YWw6YWxwdw==") // al:alpw
            .header(header::CONTENT_LENGTH, 1)
            .body(Body::from("x"))
            .unwrap(),
    )
    .await;
    assert!(r.status().is_client_error(), "{}", r.status());
    // a session cookie is not even read: the listing says anonymous
    let r = send(&t, get("/share/read-only-0001/?ls&pw=alpw")).await;
    let j: Value = serde_json::from_str(&body(r).await).unwrap();
    assert_eq!(j["acct"], "*", "{j}");
    assert_eq!(j["perms"], json!(["read", "get"]), "{j}");
}

#[tokio::test]
async fn share_password_cookie_throttle_and_headers() {
    let t = setup();
    let pw = "p &#%+: ü";
    let (s, b) = create(
        &t,
        json!({"k": "locked-share-01", "vp": ["/docs/"], "perms": ["read"], "pw": pw}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let (s, b) = create(
        &t,
        json!({"k": "locked-share-02", "vp": ["/docs/"], "perms": ["read"], "pw": pw}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");

    // locked: 401; a browser opening it gets the app (which shows the prompt), 200
    assert_eq!(
        send(&t, get("/share/locked-share-01/a.txt")).await.status(),
        StatusCode::UNAUTHORIZED
    );
    if fp_http::spa::available() {
        let r = send(&t, nav("/share/locked-share-01/")).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert!(hdr(r.headers(), "content-security-policy").contains("default-src 'self'"));
        let html = body(r).await;
        assert!(html.contains("/share/.cpr/ui/assets/"), "{html}");
        assert!(
            !html.contains("\"/.cpr/ui/") && !html.contains("%FP_UI%"),
            "{html}"
        );
    }

    // the app's way, x-fp-pw percent-encoded (unicode and URL-special characters): unlocked,
    // and a cookie scoped to this share alone
    let r = send(
        &t,
        req("GET", "/share/locked-share-01/?ls")
            .header("x-fp-pw", "p%20%26%23%25%2B%3A%20%C3%BC")
            .header("x-forwarded-proto", "https")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
    let c = unlock_cookie(&r, "locked-share-01").expect("an unlock cookie");
    for part in [
        "Path=/share/locked-share-01/",
        "HttpOnly",
        "SameSite=Lax",
        "Max-Age=",
    ] {
        assert!(c.contains(part), "{part} in {c}");
    }
    assert!(c.contains("; Secure"), "behind TLS: {c}");
    let pair = c.split(';').next().unwrap().to_owned();
    // the cookie alone opens files (what <img>, <video> and a new tab send), with Range
    let r = send(
        &t,
        req("GET", "/share/locked-share-01/a.txt")
            .header(header::COOKIE, &pair)
            .header(header::RANGE, "bytes=0-0")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        unlock_cookie(&r, "locked-share-01"),
        None,
        "a valid cookie is kept as is"
    );
    // not another share with the same password
    let other = pair.replacen("fp_s_locked-share-01", "fp_s_locked-share-02", 1);
    let r = send(
        &t,
        req("GET", "/share/locked-share-02/a.txt")
            .header(header::COOKIE, &other)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    assert!(
        unlock_cookie(&r, "locked-share-02").is_some_and(|c| c.contains("Max-Age=0")),
        "a wrong cookie is cleared"
    );
    // ?pw= in the URL (curl) works too, and never reaches the access log (Query::loggable)
    let enc = "p%20%26%23%25%2B%3A%20%C3%BC";
    let r = send(&t, get(&format!("/share/locked-share-02/a.txt?pw={enc}"))).await;
    assert_eq!(r.status(), StatusCode::OK);

    // strict headers, and active content as a sandboxed download
    let r = send(
        &t,
        req("GET", "/share/locked-share-01/page.html")
            .header(header::COOKIE, &pair)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
    let h = r.headers();
    assert_eq!(hdr(h, "referrer-policy"), "no-referrer");
    assert_eq!(hdr(h, "x-robots-tag"), "noindex, nofollow");
    assert_eq!(hdr(h, "x-content-type-options"), "nosniff");
    assert_eq!(hdr(h, "content-security-policy"), "sandbox");
    assert!(
        hdr(h, "content-type").starts_with("text/plain"),
        "{}",
        hdr(h, "content-type")
    );
    assert!(hdr(h, "content-disposition").starts_with("attachment"));
    let r = send(&t, get("/share/old/pic.svg")).await;
    assert!(hdr(r.headers(), "content-disposition").starts_with("attachment"));
    let r = send(&t, get("/share/old/pic.svg?txt")).await;
    assert_eq!(
        hdr(r.headers(), "content-disposition"),
        "",
        "?txt shows the text"
    );

    // brute force: 3 wrong from one IP, then 429 with Retry-After even for the right one
    for _ in 0..3 {
        let r = send_from(
            &t,
            "10.0.0.7",
            req("GET", "/share/locked-share-01/?ls")
                .header("pw", "nope")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    }
    let r = send_from(
        &t,
        "10.0.0.7",
        req("GET", "/share/locked-share-01/?ls")
            .header("x-fp-pw", enc)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
    let wait: u64 = hdr(r.headers(), "retry-after").parse().unwrap();
    assert!((590..=600).contains(&wait), "{wait}");
    assert_eq!(hdr(r.headers(), "referrer-policy"), "no-referrer");
    // the cookie still works for the one who has it (no password is checked)
    let r = send_from(
        &t,
        "10.0.0.7",
        req("GET", "/share/locked-share-01/a.txt")
            .header(header::COOKIE, &pair)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);

    // the owner deletes the share: the link is dead, cookie or not
    let r = send(
        &t,
        req("POST", "/?eshare=rm&skey=locked-share-01&pw=alpw")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
    let r = send(
        &t,
        req("GET", "/share/locked-share-01/a.txt")
            .header(header::COOKIE, &pair)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn share_assets_are_served_under_the_prefix() {
    let t = setup();
    let r = send(&t, get("/share/.cpr/ui/nope.js")).await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert_eq!(hdr(r.headers(), "referrer-policy"), "no-referrer");
    if !fp_http::spa::available() {
        eprintln!("web/dist not built: skipping the asset checks");
        return;
    }
    let r = send(&t, nav("/share/old/"));
    let html = body(r.await).await;
    let js = html
        .split('"')
        .find(|s| s.starts_with("/share/.cpr/ui/assets/") && s.ends_with(".js"))
        .expect("a script under /share/.cpr/ui/")
        .to_owned();
    let r = send(&t, get(&js)).await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(
        hdr(r.headers(), "cache-control"),
        "max-age=31536000, immutable"
    );
    assert!(hdr(r.headers(), "content-type").contains("javascript"));
    // the same file as the main app's
    let main = send(&t, get(&js.replacen("/share", "", 1))).await;
    assert_eq!(hdr(main.headers(), "etag"), hdr(r.headers(), "etag"));
    // the main page names the main base
    let r = send(&t, nav("/docs/?pw=alpw")).await;
    let html = body(r).await;
    assert!(
        html.contains("\"/.cpr/ui/assets/") && !html.contains("/share/.cpr"),
        "{html}"
    );
}

#[tokio::test]
async fn share_keys_and_lifetimes_at_creation() {
    let t = setup();
    for (k, why) in [
        ("box", "too short"),
        ("aaaaaaaaaaaa", "too easy"),
        ("202611281200", "too easy"),
        (".cpr", "A-Z a-z"),
    ] {
        let (s, b) = create(&t, json!({"k": k, "vp": ["/docs/"], "perms": ["read"]})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{k}: {b}");
        assert!(b.contains(why), "{k}: {b}");
    }
    // an imported short key still works
    let r = send(&t, get("/share/old/a.txt")).await;
    assert_eq!(body(r).await, "a");
    // shr-exp-max: "never" and "two days" both become one day
    for exp in ["", "2880"] {
        let (s, b) = create(&t, json!({"vp": ["/docs/"], "perms": ["read"], "exp": exp})).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }
    let r = send(&t, get("/?shares&pw=alpw")).await;
    let j: Value = serde_json::from_str(&body(r).await).unwrap();
    let now = j["now"].as_i64().unwrap();
    let fresh: Vec<_> = j["shares"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["k"] != "old")
        .collect();
    assert_eq!(fresh.len(), 2);
    for s in fresh {
        let left = s["expires"].as_i64().unwrap() - now;
        assert!((86_390..=86_400).contains(&left), "{s}");
    }
}
