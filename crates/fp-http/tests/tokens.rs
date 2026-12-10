//! API tokens end to end (docs/TOKENS.md): a signed-in user makes a token; it works as its
//! owner, narrowed to its permissions and folders, through `Bearer`, `PW:`, `?pw=` and Basic
//! `token:`; the nginx gate answers 204/401; a token cannot mint tokens; revoked = dead.

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use tower::ServiceExt;

struct T {
    _d: tempfile::TempDir,
    app: axum::Router,
}

/// al: `rwmd` on `/` (with `/music` and `/docs` folders); bo: read only.
fn setup() -> T {
    setup_with("")
}

fn setup_with(extra_global: &str) -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for f in ["root/music", "root/docs", "hist"] {
        std::fs::create_dir_all(p.join(f)).unwrap();
    }
    std::fs::write(p.join("root/music/a.txt"), "song").unwrap();
    std::fs::write(p.join("root/docs/b.txt"), "doc").unwrap();
    let cfg = format!(
        "[global]\n  hist: {r}/hist\n{extra_global}[accounts]\n  al: alpassword\n  bo: bopassword\n\
         [/]\n  {r}/root\n  accs:\n    rwmd: al\n    r: bo\n",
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

async fn send(
    t: &T,
    method: &str,
    uri: &str,
    hdrs: &[(&str, &str)],
    body: &str,
) -> (StatusCode, String) {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "files.example");
    for (k, v) in hdrs {
        b = b.header(*k, *v);
    }
    let mut req = b.body(Body::from(body.to_owned())).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()));
    let r = t.app.clone().oneshot(req).await.unwrap();
    let s = r.status();
    let b = r.into_body().collect().await.unwrap().to_bytes();
    (s, String::from_utf8_lossy(&b).into_owned())
}

const AL: (&str, &str) = ("pw", "alpassword");

async fn make(t: &T, body: &str) -> (String, String) {
    let (s, b) = send(
        t,
        "POST",
        "/.cpr/tokens",
        &[AL, ("content-type", "application/json")],
        body,
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let j: serde_json::Value = serde_json::from_str(&b).unwrap();
    (
        j["token"].as_str().unwrap().to_owned(),
        j["info"]["id"].as_str().unwrap().to_owned(),
    )
}

#[tokio::test]
async fn tokens_act_as_their_owner_narrowed() {
    let t = setup();
    // anonymous cannot make one
    let (s, _) = send(
        &t,
        "POST",
        "/.cpr/tokens",
        &[],
        r#"{"name":"x","perms":"r"}"#,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // a read-only token limited to /music
    let (tok, id) = make(
        &t,
        r#"{"name":"ship","perms":"r","paths":["/music"],"days":30}"#,
    )
    .await;
    let bearer = format!("Bearer {tok}");
    let auth = [("authorization", bearer.as_str())];
    assert_eq!(
        send(&t, "GET", "/music/a.txt", &auth, "").await,
        (StatusCode::OK, "song".into())
    );
    // outside its folders: nothing there
    assert_eq!(
        send(&t, "GET", "/docs/b.txt", &auth, "").await.0,
        StatusCode::NOT_FOUND
    );
    // read only, although al may write
    let (s, _) = send(&t, "PUT", "/music/new.txt", &auth, "x").await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::UNAUTHORIZED,
        "{s}"
    );
    // the same token as PW:, ?pw= and Basic token:
    assert_eq!(
        send(&t, "GET", "/music/a.txt", &[("pw", tok.as_str())], "")
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        send(&t, "GET", &format!("/music/a.txt?pw={tok}"), &[], "")
            .await
            .0,
        StatusCode::OK
    );
    let basic = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("token:{tok}"))
    );
    assert_eq!(
        send(
            &t,
            "GET",
            "/music/a.txt",
            &[("authorization", basic.as_str())],
            ""
        )
        .await
        .0,
        StatusCode::OK
    );
    // the nginx gate: 204 with the owner for a token, 401 for anything else
    let (s, _) = send(&t, "GET", "/.cpr/auth", &auth, "").await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    // nginx's subrequest keeps the method: a token client's upload asks with PUT/POST
    for m in ["PUT", "POST", "DELETE", "MKCOL"] {
        assert_eq!(
            send(&t, m, "/.cpr/auth", &auth, "").await.0,
            StatusCode::NO_CONTENT,
            "{m}"
        );
        assert_eq!(
            send(&t, m, "/.cpr/auth", &[], "").await.0,
            StatusCode::UNAUTHORIZED,
            "{m}"
        );
    }
    assert_eq!(
        send(&t, "GET", "/.cpr/auth", &[], "").await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&t, "GET", "/.cpr/auth", &[AL], "").await.0,
        StatusCode::UNAUTHORIZED,
        "a password is not a token"
    );
    let wrong = format!("Bearer {}x", &tok[..tok.len() - 1]);
    assert_eq!(
        send(
            &t,
            "GET",
            "/.cpr/auth",
            &[("authorization", wrong.as_str())],
            ""
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    // One credential per request (security review 2026-12-09, finding 4): a valid token in
    // one channel and something else in another is refused, at the gate and at the app.
    let pw_tok = [("pw", tok.as_str())];
    assert_eq!(
        send(&t, "GET", "/music/a.txt?pw=alpassword", &pw_tok, "")
            .await
            .0,
        StatusCode::UNAUTHORIZED,
        "token in PW: + a password in ?pw= must not log in"
    );
    let bearer_pw = [("authorization", format!("Bearer {tok}"))];
    let bearer_pw = [(bearer_pw[0].0, bearer_pw[0].1.as_str()), AL];
    assert_eq!(
        send(&t, "GET", "/music/a.txt", &bearer_pw, "").await.0,
        StatusCode::UNAUTHORIZED,
        "Bearer token + a password in PW: must not pass"
    );
    // the gate sees the original query (X-Original-URI), so ?pw=fpt_ passes it
    let orig = format!("/music/a.txt?pw={tok}");
    assert_eq!(
        send(
            &t,
            "GET",
            "/.cpr/auth",
            &[("x-original-uri", orig.as_str())],
            ""
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    // ...and a token header with a different ?pw= in the original query does not
    assert_eq!(
        send(
            &t,
            "GET",
            "/.cpr/auth",
            &[
                ("x-original-uri", "/music/a.txt?pw=alpassword"),
                ("pw", tok.as_str())
            ],
            ""
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );

    // a token cannot make or list tokens
    let (s, _) = send(
        &t,
        "POST",
        "/.cpr/tokens",
        &[auth[0], ("content-type", "application/json")],
        r#"{"name":"y","perms":"r"}"#,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // listed for al, without the secret; not for bo
    let (s, b) = send(&t, "GET", "/.cpr/tokens", &[AL], "").await;
    assert!(
        s == StatusCode::OK && b.contains("ship") && !b.contains(&tok[17..]),
        "{b}"
    );
    let (_, b) = send(&t, "GET", "/.cpr/tokens", &[("pw", "bopassword")], "").await;
    assert!(!b.contains("ship"), "{b}");
    // bo cannot revoke it; al can; then it is dead everywhere
    assert_eq!(
        send(
            &t,
            "DELETE",
            &format!("/.cpr/tokens/{id}"),
            &[("pw", "bopassword")],
            ""
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&t, "DELETE", &format!("/.cpr/tokens/{id}"), &[AL], "")
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(&t, "GET", "/.cpr/auth", &auth, "").await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&t, "GET", "/music/a.txt", &auth, "").await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_writing_token_writes_and_bad_requests_are_refused() {
    let t = setup();
    let (tok, _) = make(&t, r#"{"name":"up","perms":"rw"}"#).await;
    let bearer = format!("Bearer {tok}");
    let (s, b) = send(
        &t,
        "PUT",
        "/music/new.txt",
        &[("authorization", bearer.as_str())],
        "hello",
    )
    .await;
    assert!(s.is_success(), "{s} {b}");
    for bad in [
        r#"{"name":"","perms":"r"}"#,
        r#"{"name":"x","perms":"q"}"#,
        r#"{"name":"x","perms":"r","paths":["../x"]}"#,
        r#"{"name":"x","perms":"r","days":99999}"#,
        "not json",
    ] {
        let (s, _) = send(
            &t,
            "POST",
            "/.cpr/tokens",
            &[AL, ("content-type", "application/json")],
            bad,
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    }
    // a cross-site page cannot make one (a page can put a password in the URL, not in a
    // `PW:` header: that needs a preflight, so header clients pass the guard, as in tests/cors.rs)
    let (s, _) = send(
        &t,
        "POST",
        "/.cpr/tokens?pw=alpassword",
        &[
            ("origin", "https://evil.example"),
            ("sec-fetch-site", "cross-site"),
            ("content-type", "application/json"),
        ],
        r#"{"name":"x","perms":"r"}"#,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

/// Automation (docs/AUTOMATION.md): a `file:` password and a `[tokens]` token whose files do
/// not exist yet are generated at load (0600); the generated password signs in, the token
/// works within its folder, it is listed as from the config; a bad token file stops the load.
#[tokio::test]
async fn secrets_in_files_are_generated_and_used() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("root/music")).unwrap();
    std::fs::write(p.join("root/music/a.txt"), "song").unwrap();
    std::fs::write(p.join("root/top.txt"), "top").unwrap();
    let sec = p.join("secrets");
    let cfg_text = format!(
        "[accounts]\n  ed: file:{s}/ed-pw\n\
         [tokens]\n  ship:\n    owner: ed\n    perms: r\n    paths: /music\n    secret: {s}/ship.token\n\
         [/]\n  {r}/root\n  accs:\n    rwmd: ed\n",
        s = sec.display(),
        r = p.display()
    );
    let mut cfg = fp_config::Config::from_str("t.conf", &cfg_text).unwrap();
    cfg.resolve_secrets().unwrap();
    let pw = std::fs::read_to_string(sec.join("ed-pw"))
        .unwrap()
        .trim()
        .to_owned();
    let tok = std::fs::read_to_string(sec.join("ship.token"))
        .unwrap()
        .trim()
        .to_owned();
    assert!(pw.len() >= 32 && tok.starts_with("fpt_"));
    for f in ["ed-pw", "ship.token"] {
        assert_eq!(
            std::fs::metadata(sec.join(f)).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let t = T {
        _d: d,
        app: fp_http::router(fp_http::AppState::new(snap)),
    };
    // the generated password is ed's
    assert_eq!(
        send(&t, "GET", "/top.txt", &[("pw", pw.as_str())], "")
            .await
            .0,
        StatusCode::OK
    );
    // the generated token: ed, read only, /music only; the gate knows it
    let bearer = format!("Bearer {tok}");
    let auth = [("authorization", bearer.as_str())];
    assert_eq!(
        send(&t, "GET", "/music/a.txt", &auth, "").await,
        (StatusCode::OK, "song".into())
    );
    assert_eq!(
        send(&t, "GET", "/top.txt", &auth, "").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&t, "GET", "/.cpr/auth", &auth, "").await.0,
        StatusCode::NO_CONTENT
    );
    // listed for ed as a config token
    let (s, b) = send(&t, "GET", "/.cpr/tokens", &[("pw", pw.as_str())], "").await;
    assert!(
        s == StatusCode::OK
            && b.contains("\"from_config\":true")
            && b.contains("ship")
            && !b.contains(&tok),
        "{s} {b}"
    );
    // a second load reads the same files (no regeneration)
    let mut again = fp_config::Config::from_str("t.conf", &cfg_text).unwrap();
    again.resolve_secrets().unwrap();
    assert_eq!(again.tokens[0].text.as_deref(), Some(tok.as_str()));
    // a token file that is not a token stops the load, saying how to fix it
    std::fs::write(sec.join("ship.token"), "hunter2\n").unwrap();
    let mut bad = fp_config::Config::from_str("t.conf", &cfg_text).unwrap();
    let e = bad.resolve_secrets().unwrap_err().to_string();
    assert!(
        e.contains("not a token") && e.contains("openssl rand"),
        "{e}"
    );
}

/// The control panel's admin actions (admin.rs): signed-in admins only; `?stack` explains
/// itself, `?idp&j` is an empty list, `?scan` without an index says why.
#[tokio::test]
async fn admin_actions_answer_admins_only() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("root")).unwrap();
    let cfg = format!(
        "[accounts]\n  ad: adpassword\n  bo: bopassword\n[/]\n  {r}/root\n  accs:\n    rwmda: ad\n    r: bo\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let t = T {
        _d: d,
        app: fp_http::router(fp_http::AppState::new(snap)),
    };
    let ad = [("pw", "adpassword")];
    assert_eq!(
        send(&t, "GET", "/?stack", &[], "").await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&t, "GET", "/?stack", &[("pw", "bopassword")], "")
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (s, b) = send(&t, "GET", "/?stack", &ad, "").await;
    assert!(
        s == StatusCode::OK
            && [
                "== process",
                "== machine",
                "== indexer",
                "== threads",
                "resident"
            ]
            .iter()
            .all(|k| b.contains(k)),
        "{b}"
    );
    // the per-thread table has at least this test's own runtime threads, with a CPU column
    assert!(
        b.lines()
            .filter(|l| l.contains('%') && l.contains("normal"))
            .count()
            >= 1,
        "{b}"
    );
    eprintln!("{b}");
    assert_eq!(
        send(&t, "GET", "/?idp&j", &ad, "").await,
        (StatusCode::OK, "[]".into())
    );
    let (s, b) = send(&t, "GET", "/?scan", &ad, "").await;
    assert!(
        s == StatusCode::SERVICE_UNAVAILABLE && b.contains("e2ds"),
        "{s} {b}"
    );
    let (s, b) = send(&t, "GET", "/?reload=cfg", &ad, "").await;
    assert!(
        s == StatusCode::NOT_IMPLEMENTED && b.contains("restart"),
        "{s} {b}"
    );
}

/// `?h&j` (phase 9): the control panel as JSON for the built-in app, the same facts as the
/// stock page; admins see the volume table, others do not.
#[tokio::test]
async fn control_panel_as_json() {
    let t = setup();
    let (s, b) = send(&t, "GET", "/?h&j", &[AL], "").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let j: serde_json::Value = serde_json::from_str(&b).unwrap();
    assert_eq!(j["acct"], "al");
    assert_eq!(j["browse"], serde_json::json!(["/"]));
    assert_eq!(j["tokens"], true);
    assert!(j["ups"].is_array() && j["dls"].is_array());
    let (_, b) = send(&t, "GET", "/?h&j", &[("pw", "bopassword")], "").await;
    let j: serde_json::Value = serde_json::from_str(&b).unwrap();
    assert_eq!(
        (j["acct"].as_str(), j["admin"].as_bool()),
        (Some("bo"), Some(false))
    );
    // a browser opening `?h` gets the app (which opens its control panel), not a stock page
    let (s, _) = send(&t, "GET", "/?h", &[AL, ("sec-fetch-dest", "document")], "").await;
    assert_eq!(s, StatusCode::OK);
}

/// A token acts for its owner, but the account's own interactive actions are not its to take:
/// it cannot set a new password (then sign in with it) or end the owner's browser sessions.
#[tokio::test]
async fn a_token_cannot_change_the_password_or_log_out() {
    let t = setup();
    let (tok, _) = make(&t, r#"{"name":"t","perms":"r"}"#).await;
    let auth = format!("Bearer {tok}");
    let form = |act: &str, extra: &str| {
        format!(
            "--XX\r\ncontent-disposition: form-data; name=\"act\"\r\n\r\n{act}\r\n{extra}--XX--\r\n"
        )
    };
    let hdrs = [
        ("authorization", auth.as_str()),
        ("content-type", "multipart/form-data; boundary=XX"),
        ("sec-fetch-site", "same-origin"),
    ];
    let chpw = form(
        "chpw",
        "--XX\r\ncontent-disposition: form-data; name=\"pw\"\r\n\r\nnewpassword\r\n",
    );
    let (s, b) = send(&t, "POST", "/", &hdrs, &chpw).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");

    let (s, b) = send(&t, "POST", "/", &hdrs, &form("logout", "")).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");

    // the account's password is unchanged (a token must not have set "newpassword")
    let (s, _) = send(&t, "GET", "/?ls&pw=alpassword", &[], "").await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = send(&t, "GET", "/?ls&pw=newpassword", &[], "").await;
    assert_ne!(s, StatusCode::OK);
}

/// Removing the owner's account ends its tokens too (`Vfs::stored_identity`'s rule), even
/// though the token row is still in the database.
#[tokio::test]
async fn a_token_ends_when_its_account_is_removed() {
    let t = setup();
    let (tok, _) = make(&t, r#"{"name":"t","perms":"r"}"#).await;
    let p = t._d.path();
    let cfg = format!(
        "[global]\n  hist: {r}/hist\n[accounts]\n  bo: bopassword\n\
         [/]\n  {r}/root\n  accs:\n    r: bo\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    // the same hist, so the token row survives; only the account is gone
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let t2 = T {
        _d: tempfile::tempdir().unwrap(),
        app: fp_http::router(fp_http::AppState::new(snap)),
    };
    let (s, _) = send(
        &t2,
        "GET",
        "/?ls",
        &[("authorization", &format!("Bearer {tok}"))],
        "",
    )
    .await;
    assert!(
        s == StatusCode::UNAUTHORIZED || s == StatusCode::FORBIDDEN,
        "{s}"
    );
}

/// Security review 2026-12-09, finding 5: with `idp-users`, a token works only while its
/// owner is in the IdP's list and enabled; an unreadable list refuses every token.
#[tokio::test]
async fn idp_users_confirms_the_owner() {
    let list = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        list.path(),
        r#"{"al":{"groups":["user"],"displayName":null}}"#,
    )
    .unwrap();
    let t = setup_with(&format!("  idp-users: {}\n", list.path().display()));
    let (tok, _) = make(&t, r#"{"name":"x","perms":"r","days":30}"#).await;
    let bearer = format!("Bearer {tok}");
    let hdr = [("authorization", bearer.as_str())];
    let get = || send(&t, "GET", "/music/a.txt", &hdr, "");
    assert_eq!(get().await.0, StatusCode::OK);
    let bump = |f: &std::path::Path, secs: u64| {
        let when = std::time::SystemTime::now() + std::time::Duration::from_secs(secs);
        std::fs::File::options()
            .write(true)
            .open(f)
            .unwrap()
            .set_modified(when)
            .unwrap();
    };
    // al leaves the IdP
    std::fs::write(list.path(), r#"{"bo":{"groups":["user"]}}"#).unwrap();
    bump(list.path(), 5);
    assert_eq!(get().await.0, StatusCode::UNAUTHORIZED);
    // al is back but disabled
    std::fs::write(list.path(), r#"{"al":{"groups":["user"],"disabled":true}}"#).unwrap();
    bump(list.path(), 10);
    assert_eq!(get().await.0, StatusCode::UNAUTHORIZED);
    // the list is unreadable: nobody is confirmed
    std::fs::write(list.path(), "{").unwrap();
    bump(list.path(), 15);
    assert_eq!(get().await.0, StatusCode::UNAUTHORIZED);
    // restored
    std::fs::write(list.path(), r#"{"al":{"groups":["user"]}}"#).unwrap();
    bump(list.path(), 20);
    assert_eq!(get().await.0, StatusCode::OK);
}
