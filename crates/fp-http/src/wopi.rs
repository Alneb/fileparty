//! WOPI host (MS-WOPI) for Euro-Office: the `?wopi=` launch page and `/wopi/files/<id>[/contents]`.
//!
//! The editor calls back with only an access token. Each call loads the session (from the
//! database: sessions survive restarts), rebuilds the identity that opened the file, and resolves
//! the path again with it — permissions, shares and containment are checked exactly as for the
//! browser, every time. Locks are WOPI locks in the shared WebDAV lock table, so a document open
//! in the editor cannot be overwritten over WebDAV and the other way round.
//! Design and decisions: docs/WOPI.md.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use axum::Json;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use fp_dav::{Holder, WOPI_LOCK_MAX, WopiConflict};
use fp_up2k::{Replace, StoreReq, Uploader};
use fp_vfs::{GroupName, Identity, Perms, Resolved, ShareKey, UserName, VPath};
use fp_wopi::{CheckFileInfo, Fetcher, Launch, Mode, Session, SessionDb};
use serde_json::json;

use crate::dav::lock_key;
use crate::error::ApiError;
use crate::file::{Opts, serve};
use crate::listing::quotep;
use crate::run::blocking;
use crate::write::{origin, pipe};
use crate::{AppState, Ctx};

/// WOPI state: the session store and the discovery fetcher.
pub struct WopiState {
    pub sessions: SessionDb,
    pub fetcher: Fetcher,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn internal(e: impl std::fmt::Display) -> ApiError {
    ApiError::Internal(e.to_string())
}

/// The permissions saving needs (`wopi-wdel`: delete too).
fn write_perms(ctx: &Ctx) -> Perms {
    if ctx.snap.config.global.wopi.write_needs_delete {
        Perms::READ | Perms::WRITE | Perms::DELETE
    } else {
        Perms::READ | Perms::WRITE
    }
}

/// The scheme + host (+ port) of a URL, for the launch page's CSP.
fn url_origin(u: &str) -> Option<&str> {
    let rest = u.split_once("://")?.1;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    Some(&u[..u.len() - rest.len() + end])
}

/// Who may frame the launch page: our own app (its office view), and the origins `acao` trusts
/// (a standalone UI elsewhere). Anyone else could frame an editor that holds the visitor's write
/// access and overlay it (clickjacking; docs/SECURITY.md §65). Entries that are not a plain
/// `scheme://host[:port]` are left out, so a config value cannot add CSP syntax; `*` is ignored
/// as for the CSRF check.
fn frame_ancestors(acao: &[String]) -> String {
    let mut out = String::from("'self'");
    for a in acao {
        let a = a.trim_end_matches('/');
        let plain = a.split_once("://").is_some_and(|(scheme, host)| {
            matches!(scheme, "http" | "https")
                && !host.is_empty()
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
        });
        if plain {
            out.push(' ');
            out.push_str(a);
        }
    }
    out
}

/// Where the editor reaches us: `wopi-api`, else the browser's origin.
fn api_base(ctx: &Ctx) -> String {
    ctx.snap
        .config
        .global
        .wopi
        .api_url
        .clone()
        .unwrap_or_else(|| origin(ctx))
        .trim_end_matches('/')
        .to_owned()
}

/// A file's WOPI id: from its real path, so every way of reaching it is one document.
fn file_id(sessions: &SessionDb, r: &Resolved) -> String {
    let p = r.disk_path();
    sessions.file_id(&std::fs::canonicalize(&p).unwrap_or(p))
}

// ---------------------------------------------------------------- launch: GET <dir>/?wopi=<name>

pub async fn launch(st: &AppState, ctx: &Arc<Ctx>) -> Result<Response, ApiError> {
    let Some(w) = st.wopi.clone() else {
        return Err(ApiError::NotFound);
    };
    let cfg = &ctx.snap.config.global.wopi;
    if !cfg.allows(ctx.acct()) {
        return Err(ApiError::Forbidden);
    }
    let name = ctx.query.get("wopi").unwrap_or_default().to_owned();
    let vp = ctx
        .vpath
        .join(&name)
        .map_err(|_| ApiError::BadRequest("invalid file name"))?;
    let Some(client) = cfg
        .client_url_for(crate::write::host(ctx))
        .map(str::to_owned)
    else {
        return Err(ApiError::Internal(
            "wopi is on but wopi-url is not set".into(),
        ));
    };
    let ext = vp
        .name()
        .rsplit_once('.')
        .map(|(_, e)| e.to_owned())
        .unwrap_or_default();
    let (c, w2) = (ctx.clone(), w.clone());
    let (sess, title) = blocking(move || {
        let r = c
            .snap
            .vfs
            .resolve(&vp, &c.id, Perms::READ)
            .map_err(|e| ApiError::from_vfs(e, c.signed_in()))?;
        if !r.metadata().map_err(ApiError::from_io)?.is_file() {
            return Err(ApiError::NotFound);
        }
        let ro = !r.perms.contains(write_perms(&c));
        let sess = Session {
            file_id: file_id(&w2.sessions, &r),
            vpath: r.vpath(),
            user: c.id.user.as_ref().map(|u| u.as_str().to_owned()),
            groups: c.id.groups.iter().map(|g| g.as_str().to_owned()).collect(),
            share: c.id.share.as_ref().map(|k| k.as_str().to_owned()),
            ro,
            origin: origin(&c),
            expires: now() + c.snap.config.global.wopi.ttl.as_secs() as i64,
        };
        Ok((sess, vp.name().to_owned()))
    })
    .await?;

    let (w3, client2) = (w.clone(), client.clone());
    let disco = blocking(move || {
        w3.fetcher.get(&client2).map_err(|e| {
            tracing::warn!("wopi: {e}");
            ApiError::Rejected(
                StatusCode::BAD_GATEWAY,
                "the office editor cannot be reached".into(),
            )
        })
    })
    .await?;
    let mode = if sess.ro { Mode::View } else { Mode::Edit };
    let Some(urlsrc) = disco.url_for(&ext, mode) else {
        return Err(ApiError::Rejected(
            StatusCode::NOT_FOUND,
            format!("the office editor cannot open .{ext} files"),
        ));
    };
    let frame = fp_wopi::frame_url(
        urlsrc,
        &format!("{}/wopi/files/{}", api_base(ctx), sess.file_id),
    );
    let (w4, s2, gated) = (w.clone(), sess.clone(), cfg.gate);
    let (token, gate_key) = blocking(move || {
        if gated {
            w4.sessions.create_gated(&s2).map(|(t, k)| (t, Some(k)))
        } else {
            w4.sessions.create(&s2).map(|t| (t, None))
        }
        .map_err(internal)
    })
    .await?;
    tracing::info!(
        user = ctx.acct(),
        ro = sess.ro,
        "wopi: session for /{} (file id {})",
        sess.vpath,
        sess.file_id
    );

    let nonce = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>());
    let editor = url_origin(&frame).unwrap_or("'none'");
    let enter = format!("{editor}{}", fp_wopi::GATE_ENTER);
    let how = match &gate_key {
        Some(key) => Launch::Gated { enter: &enter, key },
        None => Launch::Direct,
    };
    let page = fp_wopi::launch_page(&title, &frame, &token, sess.expires * 1000, &nonce, how);
    let ancestors = frame_ancestors(&ctx.snap.config.global.acao);
    let csp = format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; \
         frame-src {editor}; form-action {editor}; base-uri 'none'; frame-ancestors {ancestors}"
    );
    let mut resp = page.into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    if let Ok(v) = HeaderValue::from_str(&csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    Ok(resp)
}

// ---------------------------------------------------------------- the editor gate (`wopi-gate`)
// The editor's host is closed by its reverse proxy except to browsers holding a gate cookie
// of a live session (docs/WOPI.md "The editor gate"). Both routes answer 404 without
// `wopi-gate`. Neither goes through the access log; the key never appears in a URL.

/// The WOPI state, when the gate is on.
fn gate_state(st: &AppState) -> Option<Arc<WopiState>> {
    let w = st.wopi.clone()?;
    st.snap.load().config.global.wopi.gate.then_some(w)
}

/// `GET /.cpr/wopi-gate`, the proxy's `auth_request`: 204 when the request's gate cookie
/// belongs to a live session, else 401.
pub async fn gate(
    axum::extract::State(st): axum::extract::State<AppState>,
    headers: HeaderMap,
) -> Response {
    let Some(w) = gate_state(&st) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(key) = crate::ctx::cookie_value(&headers, fp_wopi::GATE_COOKIE) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    match blocking(move || w.sessions.gate(&key).map_err(internal)).await {
        Ok(Some(_)) => StatusCode::NO_CONTENT.into_response(),
        Ok(None) => StatusCode::UNAUTHORIZED.into_response(),
        Err(e) => e.into_response_for(false),
    }
}

/// A form body (`application/x-www-form-urlencoded`) as pairs; `None` if it is not one.
fn form_fields(body: &[u8]) -> Option<Vec<(String, String)>> {
    let body = std::str::from_utf8(body).ok()?;
    body.split('&')
        .filter(|p| !p.is_empty())
        .map(|part| {
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            let dec = |s: &str| {
                percent_encoding::percent_decode_str(&s.replace('+', " "))
                    .decode_utf8()
                    .ok()
                    .map(|c| c.into_owned())
            };
            Some((dec(k)?, dec(v)?))
        })
        .collect()
}

/// `POST /.cpr/wopi-enter`, reached as `<editor>/.fp-wopi/enter` (the launch page's form, on
/// the editor's host): with a live gate key, set it as the gate cookie and post the access
/// token on to the editor URL. Cross-origin by design: the key is what is checked, so the
/// CSRF check of other writes does not apply.
pub async fn enter(
    axum::extract::State(st): axum::extract::State<AppState>,
    body: Body,
) -> Response {
    let Some(w) = gate_state(&st) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(bytes) = axum::body::to_bytes(body, ENTER_MAX_BODY).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Some(fields) = form_fields(&bytes) else {
        return ApiError::BadRequest("not a form").into_response_for(false);
    };
    let field = |k: &str| {
        fields
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let (key, to, token, ttl) = (
        field("fp_gate"),
        field("fp_to"),
        field("access_token"),
        field("access_token_ttl"),
    );
    if !fp_wopi::same_origin_path(&to) {
        return ApiError::BadRequest("fp_to must be a path on this host").into_response_for(false);
    }
    if !ttl.bytes().all(|b| b.is_ascii_digit()) {
        return ApiError::BadRequest("access_token_ttl must be a number").into_response_for(false);
    }
    let found =
        match blocking(move || w.sessions.gate(&key).map_err(internal).map(|s| (s, key))).await {
            Ok(x) => x,
            Err(e) => return e.into_response_for(false),
        };
    let ((origin, expires), key) = match found {
        (Some(s), key) => (s, key),
        (None, _) => return StatusCode::UNAUTHORIZED.into_response(),
    };
    let nonce = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>());
    let page = fp_wopi::enter_page(&to, &token, &ttl, &nonce);
    // Framed by the launch page, itself in the app: the session's origin and `acao`'s.
    // 'self' (the editor's host) is not among them; frame_ancestors checks every entry.
    let mut trusted = vec![origin];
    trusted.extend(st.snap.load().config.global.acao.iter().cloned());
    let ancestors = frame_ancestors(&trusted).replacen("'self' ", "", 1);
    let csp = format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; \
         form-action 'self'; base-uri 'none'; frame-ancestors {ancestors}"
    );
    // Host-only on the editor's host, never sent cross-site, unreadable by its scripts; it
    // ends with the session (a reopen makes a new one, overwriting this).
    let cookie = format!(
        "{}={key}; Path=/; Max-Age={}; Secure; HttpOnly; SameSite=Strict",
        fp_wopi::GATE_COOKIE,
        (expires - now()).max(1)
    );
    let mut resp = page.into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    if let Ok(v) = HeaderValue::from_str(&csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        h.insert(header::SET_COOKIE, v);
    }
    resp
}

/// The entry's form: four short fields; anything bigger is not ours.
const ENTER_MAX_BODY: usize = 16 << 10;

// ---------------------------------------------------------------- the editor's calls

/// `/wopi/files/<id>` or `/wopi/files/<id>/contents`.
enum Target {
    File,
    Contents,
}

/// A checked editor request: the session, the file resolved for its identity, and who asks.
struct Call {
    sess: Session,
    id: Identity,
    file: Resolved,
    holder: Holder,
}

impl Call {
    fn may_write(&self, ctx: &Ctx) -> bool {
        !self.sess.ro && self.file.perms.contains(write_perms(ctx))
    }
    fn href(&self) -> String {
        format!("/{}", self.sess.vpath)
    }
}

/// The identity a session was opened with (names that no longer parse: no access).
/// The session's identity as the config sees it now ([`fp_vfs::Vfs::stored_identity`]): an
/// account removed since launch is refused, config groups are the current ones.
fn identity(vfs: &fp_vfs::Vfs, s: &Session) -> Result<Identity, ApiError> {
    let share = match &s.share {
        Some(k) => Some(ShareKey::new(k).ok_or(ApiError::Unauthorized)?),
        None => None,
    };
    let Some(u) = &s.user else {
        return Ok(Identity {
            user: None,
            groups: BTreeSet::new(),
            share,
            scope: None,
        });
    };
    let user = UserName::new(u).map_err(|_| ApiError::Unauthorized)?;
    let groups: BTreeSet<GroupName> = s
        .groups
        .iter()
        .filter_map(|g| GroupName::new(g).ok())
        .collect();
    vfs.stored_identity(&user, &groups, share)
        .ok_or(ApiError::Unauthorized)
}

/// Token → session → identity → the file, checked again (blocking).
fn check(w: &WopiState, ctx: &Ctx, fid: &str) -> Result<Call, ApiError> {
    let token = ctx
        .query
        .get("access_token")
        .ok_or(ApiError::Unauthorized)?;
    let sess = w
        .sessions
        .get(token)
        .map_err(internal)?
        .ok_or(ApiError::Unauthorized)?;
    if sess.file_id != fid {
        return Err(ApiError::Unauthorized); // a token for another document
    }
    let id = identity(&ctx.snap.vfs, &sess)?;
    let vp = VPath::parse(&sess.vpath).map_err(|_| ApiError::NotFound)?;
    let file = ctx
        .snap
        .vfs
        .resolve(&vp, &id, Perms::READ)
        .map_err(|e| match e {
            fp_vfs::VfsError::NotFound => ApiError::NotFound,
            _ => ApiError::Unauthorized, // access was revoked
        })?;
    if !file.metadata().map_err(ApiError::from_io)?.is_file() || file_id(&w.sessions, &file) != fid
    {
        return Err(ApiError::NotFound); // moved away, or something else is at that path now
    }
    let holder = Holder {
        user: sess.user.clone(),
        ip: ctx.client_ip,
    };
    Ok(Call {
        sess,
        id,
        file,
        holder,
    })
}

fn header<'a>(h: &'a HeaderMap, k: &str) -> Option<&'a str> {
    h.get(k).and_then(|v| v.to_str().ok())
}

/// `X-WOPI-ItemVersion` / `Version`: changes with every save.
fn version(m: &std::fs::Metadata) -> String {
    let ns = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    format!("{ns}-{}", m.len())
}

/// 409 with the lock now on the file (MS-WOPI lock mismatch).
fn conflict(c: WopiConflict, why: &str) -> Response {
    let mut r = StatusCode::CONFLICT.into_response();
    let h = r.headers_mut();
    h.insert(
        "x-wopi-lock",
        HeaderValue::from_str(&c.current).unwrap_or(HeaderValue::from_static("")),
    );
    if let Ok(v) = HeaderValue::from_str(why) {
        h.insert("x-wopi-lockfailurereason", v);
    }
    r
}

/// `/wopi/files/…` (GET or POST); `rest` is the path after `wopi/files/`.
pub async fn api(
    st: &AppState,
    ctx: &Arc<Ctx>,
    rest: &str,
    post: bool,
    body: Body,
) -> Result<Response, ApiError> {
    let Some(w) = st.wopi.clone() else {
        return Err(ApiError::NotFound);
    };
    let (fid, target) = match rest.split_once('/') {
        None => (rest.to_owned(), Target::File),
        Some((f, "contents")) => (f.to_owned(), Target::Contents),
        _ => return Err(ApiError::NotFound),
    };
    let (c, w2, f2) = (ctx.clone(), w.clone(), fid.clone());
    let call = blocking(move || check(&w2, &c, &f2)).await?;
    let ovr = header(&ctx.headers, "x-wopi-override")
        .unwrap_or("")
        .to_ascii_uppercase();
    match (target, post, ovr.as_str()) {
        (Target::File, false, _) => check_file_info(ctx, call).await,
        (Target::Contents, false, _) => get_file(ctx, call).await,
        (Target::Contents, true, "" | "PUT") => put_file(st, ctx, call, body).await,
        (Target::File, true, "LOCK" | "GET_LOCK" | "REFRESH_LOCK" | "UNLOCK") => {
            lock(st, ctx, &call, &ovr)
        }
        (Target::File, true, "PUT_RELATIVE") => put_relative(st, ctx, &w, call, body).await,
        (Target::File, true, _) => Err(ApiError::Rejected(
            StatusCode::NOT_IMPLEMENTED,
            format!("X-WOPI-Override {ovr:?} is not supported"),
        )),
        (Target::Contents, true, _) => Err(ApiError::BadRequest("unexpected X-WOPI-Override")),
    }
}

async fn check_file_info(ctx: &Arc<Ctx>, call: Call) -> Result<Response, ApiError> {
    let m = call.file.metadata().map_err(ApiError::from_io)?;
    let who = call.sess.user.clone().unwrap_or_else(|| "*".into());
    let (dir, name) = call
        .sess
        .vpath
        .rsplit_once('/')
        .map_or(("", call.sess.vpath.as_str()), |(d, n)| (d, n));
    let can_write = call.may_write(ctx);
    let host_edit = (!call.sess.origin.is_empty()).then(|| {
        let dir = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        format!(
            "{}/{}?wopi={}",
            call.sess.origin,
            quotep(&dir),
            quotep(name)
        )
    });
    let info = CheckFileInfo {
        base_file_name: name.to_owned(),
        owner_id: who.clone(),
        size: m.len(),
        user_id: who.clone(),
        user_friendly_name: who,
        version: version(&m),
        last_modified_time: fp_wopi::iso_time(m.modified().unwrap_or(UNIX_EPOCH)),
        user_can_write: can_write,
        read_only: !can_write,
        user_can_not_write_relative: !can_write,
        supports_locks: true,
        supports_get_lock: true,
        supports_extended_lock_length: true,
        supports_update: true,
        supports_rename: false,
        user_can_rename: false,
        host_edit_url: host_edit,
    };
    Ok(Json(info).into_response())
}

async fn get_file(ctx: &Arc<Ctx>, call: Call) -> Result<Response, ApiError> {
    let v = call.file.metadata().map(|m| version(&m)).ok();
    let opts = Opts {
        head: false,
        download: true,
        as_text: false,
    };
    let mut r = serve(call.file, &ctx.headers, opts).await?;
    if let Some(v) = v.and_then(|v| HeaderValue::from_str(&v).ok()) {
        r.headers_mut().insert("x-wopi-itemversion", v);
    }
    Ok(r)
}

/// The announced body size (`Content-Length`, else `X-WOPI-Size`).
fn body_size(ctx: &Ctx) -> Option<u64> {
    header(&ctx.headers, "content-length")
        .or_else(|| header(&ctx.headers, "x-wopi-size"))
        .and_then(|v| v.parse().ok())
}

async fn put_file(
    st: &AppState,
    ctx: &Arc<Ctx>,
    call: Call,
    body: Body,
) -> Result<Response, ApiError> {
    if !call.may_write(ctx) {
        return Err(ApiError::Forbidden);
    }
    let lock_id = header(&ctx.headers, "x-wopi-lock").filter(|s| !s.is_empty());
    if let Err(c) = st.locks.wopi_may_write(
        &lock_key(&call.file),
        &call.href(),
        lock_id,
        call.holder.clone(),
    ) {
        return Ok(conflict(c, "the file is locked by someone else"));
    }
    let m = call.file.metadata().map_err(ApiError::from_io)?;
    // Collabora's overwrite guard, as upstream
    if let Some(ts) = header(&ctx.headers, "x-cool-wopi-timestamp")
        && ts != fp_wopi::iso_time(m.modified().unwrap_or(UNIX_EPOCH))
    {
        return Ok((StatusCode::CONFLICT, Json(json!({"COOLStatusCode": 1010}))).into_response());
    }
    let (folder, name) = call
        .file
        .split_last()
        .map(|(f, n)| (f, n.to_owned()))
        .ok_or(ApiError::NotFound)?;
    let who = Uploader {
        ip: ctx.client_ip.to_string(),
        user: call.sess.user.clone(),
        may_delete: true, // replacing the file in place is what saving means
        life: None,
    };
    let size = body_size(ctx);
    let (up, f2, n2) = (st.up2k.clone(), folder.clone(), name.clone());
    let _busy = st.busy();
    let stored = pipe(body.into_data_stream(), move |it| {
        let req = StoreReq {
            name: &n2,
            replace: Replace::Always,
            size,
            lmod: None,
        };
        up.store(&f2, &req, &who, it)
    })
    .await??;
    if stored.name != name {
        return Err(ApiError::Internal(format!(
            "saved as {:?} instead of {name:?}",
            stored.name
        )));
    }
    let m = call.file.metadata().map_err(ApiError::from_io)?;
    tracing::info!(
        user = call.sess.user.as_deref().unwrap_or("*"),
        "wopi: saved /{} ({} bytes)",
        call.sess.vpath,
        m.len()
    );
    let mut r =
        Json(json!({"LastModifiedTime": fp_wopi::iso_time(m.modified().unwrap_or(UNIX_EPOCH))}))
            .into_response();
    if let Ok(v) = HeaderValue::from_str(&version(&m)) {
        r.headers_mut().insert("x-wopi-itemversion", v);
    }
    Ok(r)
}

fn lock(st: &AppState, ctx: &Ctx, call: &Call, op: &str) -> Result<Response, ApiError> {
    let key = lock_key(&call.file);
    if op == "GET_LOCK" {
        let cur = st.locks.wopi_get(&key);
        let mut r = StatusCode::OK.into_response();
        r.headers_mut().insert(
            "x-wopi-lock",
            HeaderValue::from_str(&cur).unwrap_or(HeaderValue::from_static("")),
        );
        return Ok(r);
    }
    if !call.may_write(ctx) {
        return Err(ApiError::Forbidden);
    }
    let id = header(&ctx.headers, "x-wopi-lock").unwrap_or("");
    if id.is_empty() || id.len() > WOPI_LOCK_MAX {
        return Err(ApiError::BadRequest("X-WOPI-Lock is missing or too long"));
    }
    let old = header(&ctx.headers, "x-wopi-oldlock").filter(|s| !s.is_empty());
    let res = match op {
        "LOCK" => st
            .locks
            .wopi_lock(&key, &call.href(), id, old, call.holder.clone()),
        "REFRESH_LOCK" => st.locks.wopi_refresh(&key, id),
        _ => st.locks.wopi_unlock(&key, id),
    };
    Ok(match res {
        Ok(()) => {
            let mut r = StatusCode::OK.into_response();
            if let Ok(v) = call.file.metadata().map(|m| version(&m))
                && let Ok(v) = HeaderValue::from_str(&v)
            {
                r.headers_mut().insert("x-wopi-itemversion", v);
            }
            r
        }
        Err(c) => conflict(c, "lock mismatch"),
    })
}

/// PUT_RELATIVE: a new file next to this one (Euro-Office: the result of converting a .doc).
/// Never overwrites: a taken name becomes `name (1).ext`, `name (2).ext`, …
async fn put_relative(
    st: &AppState,
    ctx: &Arc<Ctx>,
    w: &Arc<WopiState>,
    call: Call,
    body: Body,
) -> Result<Response, ApiError> {
    if !call.may_write(ctx) {
        return Err(ApiError::Forbidden);
    }
    let sugg = header(&ctx.headers, "x-wopi-suggestedtarget");
    let rel = header(&ctx.headers, "x-wopi-relativetarget");
    let wanted = match (sugg, rel) {
        (Some(s), None) | (None, Some(s)) => s,
        _ => {
            return Err(ApiError::BadRequest(
                "exactly one of X-WOPI-SuggestedTarget / RelativeTarget",
            ));
        }
    };
    let (_, orig) = call.file.split_last().ok_or(ApiError::NotFound)?;
    let name = fp_wopi::relative_target(wanted, orig)
        .map_err(|_| ApiError::BadRequest("unusable target name"))?;
    // the new file needs write permission in the folder, for the session's identity
    let parent_vp = VPath::parse(&call.sess.vpath)
        .ok()
        .and_then(|v| v.parent())
        .unwrap_or_default();
    let (c, id) = (ctx.clone(), call.id.clone());
    let folder = blocking(move || {
        c.snap
            .vfs
            .resolve(&parent_vp, &id, Perms::WRITE)
            .map_err(|_| ApiError::Forbidden)
    })
    .await?;
    let (f2, n2) = (folder.clone(), name.clone());
    let free = blocking(move || {
        let dir = f2.open_dir().map_err(ApiError::from_io)?;
        (0..1000u32)
            .map(|n| {
                if n == 0 {
                    n2.clone()
                } else {
                    fp_wopi::numbered(&n2, n)
                }
            })
            .find(|cand| dir.symlink_metadata(cand).is_err())
            .ok_or(ApiError::Rejected(
                StatusCode::CONFLICT,
                "no free file name".into(),
            ))
    })
    .await?;
    let who = Uploader {
        ip: ctx.client_ip.to_string(),
        user: call.sess.user.clone(),
        may_delete: false,
        life: None,
    };
    let size = body_size(ctx);
    let (up, f3, n3) = (st.up2k.clone(), folder.clone(), free.clone());
    let _busy = st.busy();
    let stored = pipe(body.into_data_stream(), move |it| {
        let req = StoreReq {
            name: &n3,
            replace: Replace::Skip, // a file that appeared meanwhile is never overwritten
            size,
            lmod: None,
        };
        up.store(&f3, &req, &who, it)
    })
    .await??;
    let new_vp = fp_vfs::join_rel(&folder.vpath(), &stored.name);
    let nv = VPath::parse(&new_vp).map_err(internal)?;
    let (c, id, w2, sess) = (ctx.clone(), call.id.clone(), w.clone(), call.sess.clone());
    let (fid, token) = blocking(move || {
        let r = c
            .snap
            .vfs
            .resolve(&nv, &id, Perms::READ)
            .map_err(internal)?;
        let fid = file_id(&w2.sessions, &r);
        let s = Session {
            file_id: fid.clone(),
            vpath: r.vpath(),
            expires: now() + c.snap.config.global.wopi.ttl.as_secs() as i64,
            ..sess
        };
        let token = w2.sessions.create(&s).map_err(internal)?;
        Ok((fid, token))
    })
    .await?;
    tracing::info!(
        user = call.sess.user.as_deref().unwrap_or("*"),
        "wopi: PUT_RELATIVE /{} -> /{new_vp}",
        call.sess.vpath
    );
    let mut reply = json!({
        "Name": stored.name,
        "Url": format!("{}/wopi/files/{fid}?access_token={token}", api_base(ctx)),
    });
    if !call.sess.origin.is_empty() {
        let dir = folder.vpath();
        let dir = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        reply["HostEditUrl"] = json!(format!(
            "{}/{}?wopi={}",
            call.sess.origin,
            quotep(&dir),
            quotep(&stored.name)
        ));
    }
    // the original's session stays valid: the editor may still save it
    Ok(Json(reply).into_response())
}

#[cfg(test)]
mod tests {
    use super::frame_ancestors;

    #[test]
    fn frame_ancestors_takes_plain_origins_only() {
        let acao = [
            "https://ui.example.org/",
            "*",
            "https://x.example; script-src *",
            "javascript:alert(1)",
            "http://[::1]:8080",
        ]
        .map(String::from);
        assert_eq!(
            frame_ancestors(&acao),
            "'self' https://ui.example.org http://[::1]:8080"
        );
        assert_eq!(frame_ancestors(&[]), "'self'");
    }
}
