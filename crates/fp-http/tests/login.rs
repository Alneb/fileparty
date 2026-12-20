//! Signing in and out over HTTP (docs/REFACTOR-login-sessions.md): the sign-in form, the
//! session cookie's attributes, sessions surviving a restart, a stale cookie not undoing a
//! fresh sign-in, logout on this device and everywhere, `?pw=x`, and bans as the form shows them.

use std::net::SocketAddr;
use std::path::Path;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use tower::ServiceExt;

/// A server on `dir` (a `hist` there, so sessions persist). Building it again on the same
/// folder is what a restart does.
fn server(dir: &Path, extra: &str) -> axum::Router {
    std::fs::create_dir_all(dir.join("root")).unwrap();
    let cfg = format!(
        "[global]\n  hist: {d}/hist\n  ban-pw: 3,60,10\n{extra}[accounts]\n  bob: hunter22\n  eve: evepw123\n\
         [/]\n  {d}/root\n  accs:\n    r: bob, eve\n",
        d = dir.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    fp_http::router(fp_http::AppState::new(
        fp_http::Snapshot::build(cfg, st).unwrap(),
    ))
}

struct Resp {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: String,
}

impl Resp {
    /// Every `Set-Cookie` of the session cookie.
    fn session_cookies(&self) -> Vec<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter(|v| v.starts_with("cppwd=") || v.starts_with("cppws="))
            .map(str::to_owned)
            .collect()
    }
    /// `cppwd=…` of the single session cookie set, for the next request.
    fn cookie_pair(&self) -> String {
        let c = self.session_cookies();
        assert_eq!(c.len(), 1, "exactly one session cookie: {c:?}");
        c[0].split(';').next().unwrap().to_owned()
    }
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not JSON: {}", self.body))
    }
}

async fn send(app: &axum::Router, mut req: Request<Body>) -> Resp {
    req.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()));
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    Resp {
        status,
        headers,
        body: String::from_utf8_lossy(&b).into_owned(),
    }
}

/// A multipart form post from our own pages (`act` and fields), as JSON API call.
fn form(fields: &[(&str, &str)], cookie: Option<&str>, https: bool) -> Request<Body> {
    let mut body = String::new();
    for (k, v) in fields {
        body += &format!("--XX\r\ncontent-disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n");
    }
    body += "--XX--\r\n";
    let mut b = Request::post("/")
        .header("content-type", "multipart/form-data; boundary=XX")
        .header("accept", "application/json")
        .header("host", "files.example")
        .header("sec-fetch-site", "same-origin");
    if let Some(c) = cookie {
        b = b.header("cookie", c);
    }
    if https {
        b = b.header("x-forwarded-proto", "https");
    }
    b.body(Body::from(body)).unwrap()
}

fn ls(cookie: &str) -> Request<Body> {
    Request::get("/?ls")
        .header("cookie", cookie)
        .body(Body::empty())
        .unwrap()
}

async fn acct(app: &axum::Router, cookie: &str) -> Option<String> {
    let r = send(app, ls(cookie)).await;
    (r.status == StatusCode::OK).then(|| r.json()["acct"].as_str().unwrap().to_owned())
}

#[tokio::test]
async fn sign_in_cookie_attributes_and_restart() {
    let d = tempfile::tempdir().unwrap();
    let app = server(d.path(), "");

    // username + password; the cookie: HttpOnly, SameSite=Lax, Path=/, Max-Age, no Secure on http
    let r = send(
        &app,
        form(
            &[("act", "login"), ("uname", "bob"), ("cppwd", "hunter22")],
            None,
            false,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        (r.json()["ok"].clone(), r.json()["acct"].clone()),
        (true.into(), "bob".into())
    );
    let set = &r.session_cookies()[0];
    // Max-Age = the smaller of `logout` (8086 h idle) and `logout-max` (90 days): 90 days
    for attr in ["HttpOnly", "SameSite=Lax", "Path=/", "Max-Age=7776000"] {
        assert!(set.contains(attr), "{attr} in {set}");
    }
    assert!(
        !set.contains("Secure") && !set.contains("hunter22"),
        "{set}"
    );
    let bob = r.cookie_pair();
    assert_eq!(acct(&app, &bob).await.as_deref(), Some("bob"));

    // over https (behind the proxy): cppws, Secure
    let r = send(
        &app,
        form(&[("act", "login"), ("cppwd", "evepw123")], None, true),
    )
    .await;
    let set = &r.session_cookies()[0];
    assert!(
        set.starts_with("cppws=fps_") && set.contains("; Secure"),
        "{set}"
    );

    // restart: a new process on the same files; the cookie still signs in
    drop(app);
    let app = server(d.path(), "");
    assert_eq!(
        acct(&app, &bob).await.as_deref(),
        Some("bob"),
        "signed in after a restart"
    );

    // a config password change ends bob's sessions
    drop(app);
    let app = {
        std::fs::create_dir_all(d.path().join("root")).unwrap();
        let text = format!(
            "[global]\n  hist: {d}/hist\n[accounts]\n  bob: changed99\n[/]\n  {d}/root\n  accs:\n    r: bob\n",
            d = d.path().display()
        );
        let cfg = fp_config::Config::from_str("t.conf", &text).unwrap();
        let st = fp_auth::AuthState::new(&cfg);
        fp_http::router(fp_http::AppState::new(
            fp_http::Snapshot::build(cfg, st).unwrap(),
        ))
    };
    assert_eq!(
        acct(&app, &bob).await,
        None,
        "the old password's session ended"
    );
}

/// After a restart (or any time the cookie went stale) the browser still sends the old cookie
/// with its sign-in: the response must set the new session and not clear it again.
#[tokio::test]
async fn a_stale_cookie_does_not_undo_a_sign_in() {
    let d = tempfile::tempdir().unwrap();
    let app = server(d.path(), "");
    let r = send(
        &app,
        form(
            &[("act", "login"), ("cppwd", "hunter22")],
            Some("cppwd=fps_stale"),
            false,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let c = r.cookie_pair();
    assert!(c.starts_with("cppwd=fps_") && c != "cppwd=fps_stale", "{c}");
    assert_eq!(acct(&app, &c).await.as_deref(), Some("bob"));
}

#[tokio::test]
async fn wrong_password_and_ban_as_the_form_shows_them() {
    let d = tempfile::tempdir().unwrap();
    let app = server(d.path(), "");
    let wrong = |pw: &'static str| {
        form(
            &[("act", "login"), ("uname", "bob"), ("cppwd", pw)],
            None,
            false,
        )
    };
    let r = send(&app, wrong("nope1")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.json()["reason"], "wrong-password");
    assert!(r.session_cookies().is_empty());
    send(&app, wrong("nope2")).await;
    send(&app, wrong("nope3")).await;
    let r = send(&app, wrong("nope4")).await; // more than ban-pw's 3
    assert_eq!(r.json()["reason"], "banned", "{}", r.body);
    let secs = r.json()["retryAfter"].as_u64().unwrap();
    assert!((500..=600).contains(&secs), "{secs}");
    assert_eq!(r.headers[header::RETRY_AFTER], secs.to_string().as_str());
    assert!(r.json()["msg"].as_str().unwrap().contains("try again in"));
    // banned: even the right password, by any route, says so
    let r = send(
        &app,
        form(
            &[("act", "login"), ("uname", "bob"), ("cppwd", "hunter22")],
            None,
            false,
        ),
    )
    .await;
    assert_eq!(r.json()["reason"], "banned");
    let r = send(
        &app,
        Request::get("/?ls&pw=hunter22")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.headers.contains_key(header::RETRY_AFTER));
    // an empty password is a plain 400, not a strike
    let d2 = tempfile::tempdir().unwrap();
    let app2 = server(d2.path(), "");
    let r = send(&app2, form(&[("act", "login"), ("cppwd", "")], None, false)).await;
    assert_eq!(
        (r.status, r.json()["reason"].clone()),
        (StatusCode::BAD_REQUEST, "no-password".into())
    );
}

#[tokio::test]
async fn logout_this_device_everywhere_and_pw_x() {
    let d = tempfile::tempdir().unwrap();
    let app = server(d.path(), "");
    let login = || {
        form(
            &[("act", "login"), ("uname", "bob"), ("cppwd", "hunter22")],
            None,
            false,
        )
    };
    let (a, b, c) = (
        send(&app, login()).await.cookie_pair(),
        send(&app, login()).await.cookie_pair(),
        send(&app, login()).await.cookie_pair(),
    );
    let eve = send(
        &app,
        form(&[("act", "login"), ("cppwd", "evepw123")], None, false),
    )
    .await
    .cookie_pair();

    // this device
    let r = send(
        &app,
        form(&[("act", "logout"), ("scope", "device")], Some(&a), false),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.session_cookies()[0].contains("Max-Age=0"));
    assert_eq!(acct(&app, &a).await, None);
    assert_eq!(acct(&app, &b).await.as_deref(), Some("bob"), "others stay");

    // `?pw=x` (upstream's logout link): this browser only, and never a wrong password
    for _ in 0..5 {
        let r = send(
            &app,
            Request::get("/?pw=x")
                .header("cookie", &b)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert!(
            r.session_cookies().iter().any(|c| c.contains("Max-Age=0")),
            "{:?}",
            r.session_cookies()
        );
    }
    assert_eq!(acct(&app, &b).await, None);
    assert_eq!(
        acct(&app, &c).await.as_deref(),
        Some("bob"),
        "not banned, c still works"
    );

    // everywhere (upstream's act=logout): every bob session, from another one
    let d2 = send(&app, login()).await.cookie_pair();
    let r = send(&app, form(&[("act", "logout")], Some(&c), false)).await;
    assert_eq!(r.json()["sessions"], 2, "{}", r.body);
    assert_eq!(acct(&app, &c).await, None);
    assert_eq!(acct(&app, &d2).await, None);
    assert_eq!(
        acct(&app, &eve).await.as_deref(),
        Some("eve"),
        "other accounts untouched"
    );

    // and it stays so after a restart
    drop(app);
    let app = server(d.path(), "");
    assert_eq!(acct(&app, &d2).await, None);
    assert_eq!(acct(&app, &eve).await.as_deref(), Some("eve"));
}

#[tokio::test]
async fn control_panel_reports_how_to_sign_in() {
    let d = tempfile::tempdir().unwrap();
    let app = server(d.path(), "");
    let r = send(&app, Request::get("/?h&j").body(Body::empty()).unwrap()).await;
    let a = &r.json()["auth"];
    assert_eq!(
        (
            a["via"].clone(),
            a["accounts"].clone(),
            a["idp"].clone(),
            a["persistent"].clone()
        ),
        ("anonymous".into(), true.into(), false.into(), true.into())
    );
    let c = send(
        &app,
        form(&[("act", "login"), ("cppwd", "hunter22")], None, false),
    )
    .await
    .cookie_pair();
    let r = send(
        &app,
        Request::get("/?h&j")
            .header("cookie", &c)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.json()["auth"]["via"], "session");
}

/// A browser opening a folder it cannot see yet gets the app (its sign-in form), as a 401.
#[tokio::test]
async fn an_unauthenticated_navigation_gets_the_app() {
    let d = tempfile::tempdir().unwrap();
    let app = server(d.path(), "");
    let nav = Request::get("/")
        .header("sec-fetch-dest", "document")
        .header("sec-fetch-mode", "navigate")
        .body(Body::empty())
        .unwrap();
    let r = send(&app, nav).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // a build without web/dist has no app to give: then the text stays
    if r.headers[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .starts_with("text/html")
    {
        assert!(r.body.contains("<script"), "the app page");
        // a reload with the app cached: 304, never a 401 with an empty body (a blank page)
        let etag = r.headers[header::ETAG].to_str().unwrap().to_owned();
        let again = Request::get("/")
            .header("sec-fetch-dest", "document")
            .header("sec-fetch-mode", "navigate")
            .header("if-none-match", etag)
            .body(Body::empty())
            .unwrap();
        assert_eq!(send(&app, again).await.status, StatusCode::NOT_MODIFIED);
    } else {
        assert!(r.body.contains("sign in required"));
    }
    // fetch() calls still get the plain error
    let r = send(&app, Request::get("/?ls").body(Body::empty()).unwrap()).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(r.body.contains("sign in required"));
}
