//! Phase 7b: the WOPI host driven like Euro-Office drives it, against a fake editor that serves
//! a discovery document (the real editor is tested on files-next, phase 10).

use std::net::SocketAddr;
use std::path::Path;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::Response;
use base64::Engine;
use http_body_util::BodyExt;
use tower::ServiceExt;

const DISCOVERY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<wopi-discovery><net-zone name="external-http"><app name="Word">
 <action name="view" ext="docx" urlsrc="EDITOR/hosting/wopi/word/view?&amp;&lt;rs=DC_LLCC&amp;&gt;"/>
 <action name="edit" ext="docx" urlsrc="EDITOR/hosting/wopi/word/edit?&amp;&lt;rs=DC_LLCC&amp;&gt;"/>
 <action name="view" ext="doc" urlsrc="EDITOR/hosting/wopi/word/view?&amp;"/>
 <action name="convert" ext="doc" targetext="docx" urlsrc="EDITOR/hosting/wopi/convert-and-edit/doc/docx?&amp;"/>
</app></net-zone></wopi-discovery>"#;

/// A fake editor: answers `/hosting/discovery`; returns its base URL.
async fn fake_editor() -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let xml = DISCOVERY.replace("EDITOR", &base);
    let app = axum::Router::new().route(
        "/hosting/discovery",
        axum::routing::get(move || {
            let xml = xml.clone();
            async move { ([(header::CONTENT_TYPE, "text/xml")], xml) }
        }),
    );
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    base
}

struct T {
    d: tempfile::TempDir,
    app: axum::Router,
    _ix: fp_db::Indexer,
}

fn config(root: &Path, editor: &str, extra: &str) -> fp_config::Config {
    // al: read+write; bo: read only
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {r}/hist\n  wopi\n  wopi-url: {editor}\n  wopi-api: http://cp.test\n{extra}\
         [accounts]\n  al: alpw\n  bo: bopw\n\
         [/]\n  {r}/pub\n  accs:\n    rwmd: al\n    r: bo\n",
        r = root.display()
    );
    fp_config::Config::from_str("t.conf", &cfg).unwrap()
}

/// A server over `d` (sessions in `<d>/hist/fileparty-wopi.db`; a second call = a restart).
fn server(d: tempfile::TempDir, editor: &str, extra: &str) -> T {
    let cfg = config(d.path(), editor, extra);
    let db =
        fp_wopi::SessionDb::open(Some(&d.path().join("hist/fileparty-wopi.db")), None).unwrap();
    let fetcher = fp_wopi::Fetcher::new(&fp_config::WopiCrt::System).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let ix = fp_db::Indexer::start(&snap.vfs);
    assert!(ix.wait_idle(std::time::Duration::from_secs(20)));
    let state = fp_http::AppState::new(snap)
        .with_indexer(ix.clone())
        .with_wopi(db, fetcher);
    T {
        d,
        app: fp_http::router(state),
        _ix: ix,
    }
}

fn fixture() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("pub/docs")).unwrap();
    std::fs::write(d.path().join("pub/docs/doc.docx"), "v1").unwrap();
    std::fs::write(d.path().join("pub/docs/legacy.doc"), "old format").unwrap();
    d
}

impl T {
    fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.d.path().join("pub").join(rel)).ok()
    }

    async fn send(
        &self,
        method: &str,
        uri: &str,
        who: Option<&str>,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Response {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "files.example");
        if let Some(w) = who {
            let v = base64::engine::general_purpose::STANDARD.encode(w);
            b = b.header(header::AUTHORIZATION, format!("Basic {v}"));
        }
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let mut r = b.body(Body::from(body.to_owned())).unwrap();
        r.extensions_mut()
            .insert(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()));
        self.app.clone().oneshot(r).await.unwrap()
    }

    /// Open `?wopi=` as `who`: (access token, file id, frame URL, response headers).
    async fn launch(
        &self,
        dir: &str,
        name: &str,
        who: &str,
    ) -> (String, String, String, HeaderMap) {
        let r = self
            .send("GET", &format!("/{dir}?wopi={name}"), Some(who), &[], "")
            .await;
        assert_eq!(r.status(), StatusCode::OK);
        let h = r.headers().clone();
        let page = text(r).await;
        let attr = |key: &str| {
            let i = page.find(key).unwrap() + key.len();
            page[i..i + page[i..].find('"').unwrap()].to_owned()
        };
        let frame = attr(r#"action=""#).replace("&amp;", "&");
        let token = attr(r#"name="access_token" value=""#);
        // the WOPISrc parameter's value only (the frame URL carries more, e.g. `&thm=2`)
        let src = frame.split("WOPISrc=").nth(1).unwrap();
        let src = src.split('&').next().unwrap();
        let src = percent_encoding::percent_decode_str(src)
            .decode_utf8()
            .unwrap();
        let fid = src
            .strip_prefix("http://cp.test/wopi/files/")
            .unwrap()
            .to_owned();
        (token, fid, frame, h)
    }

    async fn info(&self, fid: &str, token: &str) -> (StatusCode, serde_json::Value) {
        let r = self
            .send(
                "GET",
                &format!("/wopi/files/{fid}?access_token={token}"),
                None,
                &[],
                "",
            )
            .await;
        let s = r.status();
        let t = text(r).await;
        (
            s,
            serde_json::from_str(&t).unwrap_or(serde_json::Value::Null),
        )
    }

    async fn wopi_post(
        &self,
        fid: &str,
        token: &str,
        contents: bool,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Response {
        let tail = if contents { "/contents" } else { "" };
        self.send(
            "POST",
            &format!("/wopi/files/{fid}{tail}?access_token={token}"),
            None,
            headers,
            body,
        )
        .await
    }
}

async fn text(r: Response) -> String {
    String::from_utf8_lossy(&r.into_body().collect().await.unwrap().to_bytes()).into_owned()
}

fn hdr<'a>(r: &'a Response, k: &str) -> &'a str {
    r.headers()
        .get(k)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

#[tokio::test(flavor = "multi_thread")]
async fn edit_lock_save_and_survive_a_restart() {
    let editor = fake_editor().await;
    let t = server(fixture(), &editor, "");

    // launch: a POST of the token into a frame, under a strict CSP
    let (tok, fid, frame, h) = t.launch("docs/", "doc.docx", "al:alpw").await;
    assert_eq!(tok.len(), 24);
    assert!(
        frame.starts_with(&format!("{editor}/hosting/wopi/word/edit?&WOPISrc=")),
        "{frame}"
    );
    let csp = h
        .get(header::CONTENT_SECURITY_POLICY)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        csp.contains(&format!("frame-src {editor};")) && csp.contains("script-src 'nonce-"),
        "{csp}"
    );
    // only our own app (and `acao` origins) may frame the editor (SECURITY §65)
    assert!(csp.ends_with("frame-ancestors 'self'"), "{csp}");
    assert_eq!(h.get(header::CACHE_CONTROL).unwrap(), "no-store");

    // CheckFileInfo / GetFile
    let (s, info) = t.info(&fid, &tok).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(info["BaseFileName"], "doc.docx");
    assert_eq!(info["Size"], 2);
    assert_eq!(info["UserCanWrite"], true);
    assert_eq!(info["UserCanNotWriteRelative"], false);
    assert_eq!(info["SupportsLocks"], true);
    assert_eq!(
        info["HostEditUrl"],
        "http://files.example/docs/?wopi=doc.docx"
    );
    let r = t
        .send(
            "GET",
            &format!("/wopi/files/{fid}/contents?access_token={tok}"),
            None,
            &[],
            "",
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    assert!(!hdr(&r, "x-wopi-itemversion").is_empty());
    assert_eq!(text(r).await, "v1");

    // the editor locks; the same account's WebDAV client cannot overwrite the open document
    let lock = |id: &'static str| [("x-wopi-override", "LOCK"), ("x-wopi-lock", id)];
    assert_eq!(
        t.wopi_post(&fid, &tok, false, &lock("L1"), "")
            .await
            .status(),
        StatusCode::OK
    );
    let r = t
        .send(
            "PUT",
            "/docs/doc.docx",
            Some("al:alpw"),
            &[("x-oc-mtime", "1")],
            "dav write",
        )
        .await;
    assert_eq!(r.status(), StatusCode::LOCKED);
    let r = t.wopi_post(&fid, &tok, false, &lock("L2"), "").await;
    assert_eq!(
        (r.status(), hdr(&r, "x-wopi-lock")),
        (StatusCode::CONFLICT, "L1")
    );
    let r = t
        .wopi_post(&fid, &tok, false, &[("x-wopi-override", "GET_LOCK")], "")
        .await;
    assert_eq!(hdr(&r, "x-wopi-lock"), "L1");

    // saving: without the lock id → 409 naming it; with it → saved in place
    let r = t
        .wopi_post(&fid, &tok, true, &[("x-wopi-override", "PUT")], "nope")
        .await;
    assert_eq!(
        (r.status(), hdr(&r, "x-wopi-lock")),
        (StatusCode::CONFLICT, "L1")
    );
    let r = t
        .wopi_post(
            &fid,
            &tok,
            true,
            &[("x-wopi-override", "PUT"), ("x-wopi-lock", "L1")],
            "v2 saved",
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(t.read("docs/doc.docx").as_deref(), Some("v2 saved"));
    assert!(text(r).await.contains("LastModifiedTime"));
    let n = std::fs::read_dir(t.d.path().join("pub/docs"))
        .unwrap()
        .count();
    assert_eq!(n, 2, "replaced in place: no renamed copy, no .PARTIAL");

    // restart: sessions are in the database, locks were in memory; saving with the lock id
    // takes the lock again
    let editor2 = editor.clone();
    let t = server(t.d, &editor2, "");
    let (s, info) = t.info(&fid, &tok).await;
    assert_eq!((s, info["Size"].as_u64()), (StatusCode::OK, Some(8)));
    let r = t
        .wopi_post(
            &fid,
            &tok,
            true,
            &[("x-wopi-override", "PUT"), ("x-wopi-lock", "L1")],
            "v3 after restart",
        )
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(t.read("docs/doc.docx").as_deref(), Some("v3 after restart"));
    let r = t
        .wopi_post(&fid, &tok, false, &[("x-wopi-override", "GET_LOCK")], "")
        .await;
    assert_eq!(hdr(&r, "x-wopi-lock"), "L1");
    let unlock = [("x-wopi-override", "UNLOCK"), ("x-wopi-lock", "L1")];
    assert_eq!(
        t.wopi_post(&fid, &tok, false, &unlock, "").await.status(),
        StatusCode::OK
    );
    let r = t
        .send(
            "PUT",
            "/docs/doc.docx",
            Some("al:alpw"),
            &[("x-oc-mtime", "1")],
            "dav again",
        )
        .await;
    assert!(r.status().is_success(), "{}", r.status());

    // bad tokens; a token for another file; unsupported operations
    assert_eq!(
        t.info(&fid, "AAAAAAAAAAAAAAAAAAAAAAAA").await.0,
        StatusCode::UNAUTHORIZED
    );
    let r = t
        .send("GET", &format!("/wopi/files/{fid}"), None, &[], "")
        .await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    let (tok2, fid2, _, _) = t.launch("docs/", "legacy.doc", "al:alpw").await;
    assert_ne!(fid, fid2);
    assert_eq!(t.info(&fid, &tok2).await.0, StatusCode::UNAUTHORIZED);
    let r = t
        .wopi_post(&fid, &tok, false, &[("x-wopi-override", "RENAME_FILE")], "")
        .await;
    assert_eq!(r.status(), StatusCode::NOT_IMPLEMENTED);

    // the file goes away: the session no longer reaches anything
    std::fs::remove_file(t.d.path().join("pub/docs/doc.docx")).unwrap();
    assert_eq!(t.info(&fid, &tok).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn readers_view_and_conversions_land_next_to_the_original() {
    let editor = fake_editor().await;
    let t = server(fixture(), &editor, "");

    // bo may only read: the view action, a read-only session, saving refused
    let (tok, fid, frame, _) = t.launch("docs/", "doc.docx", "bo:bopw").await;
    assert!(frame.contains("/word/view?"), "{frame}");
    let (_, info) = t.info(&fid, &tok).await;
    assert_eq!(
        (info["UserCanWrite"].as_bool(), info["ReadOnly"].as_bool()),
        (Some(false), Some(true))
    );
    assert_eq!(info["UserCanNotWriteRelative"], true);
    let r = t
        .wopi_post(&fid, &tok, true, &[("x-wopi-override", "PUT")], "evil")
        .await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = t
        .wopi_post(
            &fid,
            &tok,
            false,
            &[
                ("x-wopi-override", "PUT_RELATIVE"),
                ("x-wopi-suggestedtarget", ".docx"),
            ],
            "x",
        )
        .await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let lock = [("x-wopi-override", "LOCK"), ("x-wopi-lock", "R")];
    assert_eq!(
        t.wopi_post(&fid, &tok, false, &lock, "").await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(t.read("docs/doc.docx").as_deref(), Some("v1"));

    // one document however it is opened: al's session has the same file id
    let (_, fid_al, _, _) = t.launch("docs/", "doc.docx", "al:alpw").await;
    assert_eq!(fid, fid_al);

    // a legacy .doc opens through the convert action; the converted file is saved beside it,
    // never over an existing file
    let (tok, fid, frame, _) = t.launch("docs/", "legacy.doc", "al:alpw").await;
    assert!(frame.contains("/convert-and-edit/doc/docx?"), "{frame}");
    let rel = |sugg: &'static str| {
        [
            ("x-wopi-override", "PUT_RELATIVE"),
            ("x-wopi-suggestedtarget", sugg),
        ]
    };
    let r = t
        .wopi_post(&fid, &tok, false, &rel(".docx"), "converted")
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let j: serde_json::Value = serde_json::from_str(&text(r).await).unwrap();
    assert_eq!(j["Name"], "legacy.docx");
    assert_eq!(
        j["HostEditUrl"],
        "http://files.example/docs/?wopi=legacy.docx"
    );
    assert_eq!(t.read("docs/legacy.docx").as_deref(), Some("converted"));
    assert_eq!(t.read("docs/legacy.doc").as_deref(), Some("old format"));
    // the reply's URL is a working session for the new file
    let url = j["Url"].as_str().unwrap();
    let rest = url.strip_prefix("http://cp.test/wopi/files/").unwrap();
    let (nfid, ntok) = rest.split_once("?access_token=").unwrap();
    let (s, info) = t.info(nfid, ntok).await;
    assert_eq!(
        (s, info["BaseFileName"].as_str()),
        (StatusCode::OK, Some("legacy.docx"))
    );

    // again: numbered; UTF-7 names decoded; paths stripped
    let r = t
        .wopi_post(&fid, &tok, false, &rel(".docx"), "second")
        .await;
    let j: serde_json::Value = serde_json::from_str(&text(r).await).unwrap();
    assert_eq!(j["Name"], "legacy (1).docx");
    let r = t
        .wopi_post(
            &fid,
            &tok,
            false,
            &rel("../../Inform+AOE-tica.docx"),
            "utf7",
        )
        .await;
    let j: serde_json::Value = serde_json::from_str(&text(r).await).unwrap();
    assert_eq!(j["Name"], "Informática.docx");
    assert_eq!(t.read("docs/Informática.docx").as_deref(), Some("utf7"));
    let r = t.wopi_post(&fid, &tok, false, &rel(".."), "x").await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn wopi_accs_and_permissions_gate_the_launch() {
    let editor = fake_editor().await;
    let t = server(fixture(), &editor, "  wopi-accs: al\n");
    let r = t
        .send("GET", "/docs/?wopi=doc.docx", Some("bo:bopw"), &[], "")
        .await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = t.send("GET", "/docs/?wopi=doc.docx", None, &[], "").await;
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = t
        .send("GET", "/docs/?wopi=missing.docx", Some("al:alpw"), &[], "")
        .await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    let r = t
        .send(
            "GET",
            "/docs/?wopi=..%2F..%2Fetc%2Fpasswd",
            Some("al:alpw"),
            &[],
            "",
        )
        .await;
    assert!(r.status().is_client_error(), "{}", r.status());
    std::fs::write(t.d.path().join("pub/docs/notes.txt"), "t").unwrap();
    let r = t
        .send("GET", "/docs/?wopi=notes.txt", Some("al:alpw"), &[], "")
        .await;
    assert_eq!(
        r.status(),
        StatusCode::NOT_FOUND,
        "the editor has no action for .txt"
    );
}

/// `wopi-gate`: the launch goes through the gate entry with a key; the entry sets the cookie
/// and posts the token on; the gate answers 204 for that cookie only while the session lives.
#[tokio::test(flavor = "multi_thread")]
async fn the_editor_gate() {
    let editor = fake_editor().await;
    let t = server(fixture(), &editor, "  wopi-gate\n");
    let r = t
        .send("GET", "/docs/?wopi=doc.docx", Some("al:alpw"), &[], "")
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let page = text(r).await;
    let attr = |key: &str| {
        let i = page.find(key).unwrap() + key.len();
        page[i..i + page[i..].find('"').unwrap()].replace("&amp;", "&")
    };
    assert_eq!(attr(r#"action=""#), format!("{editor}/.fp-wopi/enter"));
    let (key, to, token) = (
        attr(r#"name="fp_gate" value=""#),
        attr(r#"name="fp_to" value=""#),
        attr(r#"name="access_token" value=""#),
    );
    assert!(to.starts_with("/hosting/wopi/word/edit?"), "{to}");
    assert_ne!(key, token);

    let gate = |cookie: String| {
        let t = &t;
        async move {
            let h = [("cookie", cookie.as_str())];
            let hs: &[(&str, &str)] = if cookie.is_empty() { &[] } else { &h };
            t.send("GET", "/.cpr/wopi-gate", None, hs, "")
                .await
                .status()
        }
    };
    assert_eq!(gate(String::new()).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        gate(format!("__Host-fp_wopi={token}")).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        gate("__Host-fp_wopi=nope".into()).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        gate(format!("a=b; __Host-fp_wopi={key}")).await,
        StatusCode::NO_CONTENT
    );
    // nginx's auth_request subrequest keeps the request's method and headers, body dropped:
    // the editor's own POSTs (multipart forms, uploads) reach the gate as such a POST. It must
    // be answered by the gate, never fall through to the file handler (live, 2026-12-10:
    // `expected field "act"` instead of the editor).
    for ctype in ["multipart/form-data; boundary=x", "application/json", ""] {
        let cookie = format!("__Host-fp_wopi={key}");
        let mut h = vec![("cookie", cookie.as_str())];
        if !ctype.is_empty() {
            h.push(("content-type", ctype));
        }
        for (m, want) in [
            ("POST", StatusCode::NO_CONTENT),
            ("PUT", StatusCode::NO_CONTENT),
        ] {
            let got = t.send(m, "/.cpr/wopi-gate", None, &h, "").await.status();
            assert_eq!(got, want, "{m} {ctype:?}");
        }
        let got = t
            .send("POST", "/.cpr/wopi-gate", None, &h[..1], "")
            .await
            .status();
        assert_eq!(got, StatusCode::NO_CONTENT);
    }
    assert_eq!(
        t.send(
            "POST",
            "/.cpr/wopi-gate",
            None,
            &[("content-type", "multipart/form-data; boundary=x")],
            ""
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );

    // the entry: form-encoded, cross-origin (no Origin check), sets the cookie, posts on
    let enc = |s: &str| {
        percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
    };
    let form = |k: &str, to: &str| {
        format!(
            "fp_gate={}&fp_to={}&access_token={}&access_token_ttl=123",
            enc(k),
            enc(to),
            enc(&token)
        )
    };
    let ct = [
        ("content-type", "application/x-www-form-urlencoded"),
        ("origin", "https://files.example"),
    ];
    let r = t
        .send("POST", "/.cpr/wopi-enter", None, &ct, &form(&key, &to))
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let cookie = hdr(&r, "set-cookie").to_owned();
    assert!(
        cookie.starts_with(&format!("__Host-fp_wopi={key}; Path=/; Max-Age=")),
        "{cookie}"
    );
    assert!(
        cookie.ends_with("; Secure; HttpOnly; SameSite=Strict"),
        "{cookie}"
    );
    let csp = hdr(&r, "content-security-policy").to_owned();
    assert!(csp.contains("form-action 'self'"), "{csp}");
    assert!(
        csp.contains("frame-ancestors http://files.example"),
        "{csp}"
    );
    assert!(!csp.contains("frame-ancestors 'self'"), "{csp}");
    let page = text(r).await;
    assert!(
        page.contains(&format!(r#"action="{}""#, to.replace('&', "&amp;"))),
        "{page}"
    );
    assert!(page.contains(&format!(r#"name="access_token" value="{token}""#)));
    assert!(
        !page.contains(&key),
        "the key goes no further than the cookie"
    );

    // refusals: a wrong key, a target off this origin, a non-number ttl
    let r = t
        .send("POST", "/.cpr/wopi-enter", None, &ct, &form("nope", &to))
        .await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    assert!(hdr(&r, "set-cookie").is_empty());
    for bad in ["//evil.example/x", "https://evil.example/", "/\\evil"] {
        let r = t
            .send("POST", "/.cpr/wopi-enter", None, &ct, &form(&key, bad))
            .await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{bad}");
    }
    let r = t
        .send(
            "POST",
            "/.cpr/wopi-enter",
            None,
            &ct,
            &form(&key, &to).replace("ttl=123", "ttl=1%3Cx"),
        )
        .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // the access token still drives the editor's calls as before
    let fid = to
        .split("WOPISrc=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    let fid = percent_encoding::percent_decode_str(fid)
        .decode_utf8()
        .unwrap();
    let fid = fid.strip_prefix("http://cp.test/wopi/files/").unwrap();
    assert_eq!(t.info(fid, &token).await.0, StatusCode::OK);
}

/// Without `wopi-gate`: a direct launch, and both gate routes are 404.
#[tokio::test(flavor = "multi_thread")]
async fn no_gate_unless_configured() {
    let editor = fake_editor().await;
    let t = server(fixture(), &editor, "");
    let (_, _, frame, _) = t.launch("docs/", "doc.docx", "al:alpw").await;
    assert!(frame.starts_with(&format!("{editor}/hosting/")), "{frame}");
    assert_eq!(
        t.send("GET", "/.cpr/wopi-gate", None, &[], "")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        t.send("POST", "/.cpr/wopi-enter", None, &[], "fp_gate=x")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}
