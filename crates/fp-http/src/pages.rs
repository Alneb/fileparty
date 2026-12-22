//! Replies of our own where upstream rendered its stock HTML pages (the stock UI and
//! upstream's source left the repository; only our UI ships). The login, logout and
//! change-password forms answer in plain text (JSON for API calls); `?h` is JSON; a browser
//! opening `?h`, `?shares` or a file with `?edit` gets the built-in app, which opens the matching
//! view itself (web/src/lib/route.js `pendingView`).

use std::sync::Arc;

use axum::http::header;
use axum::response::{IntoResponse, Response};

use crate::error::ApiError;
use crate::run::blocking;
use crate::{AppState, Ctx, listing};

/// A short reply: plain text, or `{"ok":…, "msg":…}` for API calls (`Accept: application/json`).
fn msg(ctx: &Ctx, status: axum::http::StatusCode, text: &str) -> Response {
    let mut r = if ctx.api {
        axum::Json(serde_json::json!({ "ok": status.is_success(), "msg": text })).into_response()
    } else {
        format!("{text}\n").into_response()
    };
    *r.status_mut() = status;
    r
}

/// One row of the control panel's uploads or downloads table (`?h&j` `ups` / `dls`). Every field
/// is plain text: the app renders it as text, never as markup, so nothing here is HTML-escaped.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct XferRow {
    /// percent done (`42%` for uploads, `42` or `--` for downloads, as upstream)
    pct: String,
    /// bytes sent so far (downloads only)
    #[serde(skip_serializing_if = "Option::is_none")]
    sent: Option<String>,
    speed: String,
    eta: String,
    idle: String,
    /// the folder's URL: percent-encoded, with a trailing slash
    dir: String,
    /// the folder for display (`a / b`)
    dir_name: String,
    /// the file name; empty when dl-list hides it from this viewer
    file: String,
}

/// A folder's (URL, display) cells for [`XferRow`]: `/a%20b/c/` and `a b / c`; the root is `/`.
fn folder_cells(dir: &str) -> (String, String) {
    if dir.is_empty() {
        ("/".to_owned(), "/".to_owned())
    } else {
        (
            format!("/{}/", listing::quotep(dir)),
            dir.replace('/', " / "),
        )
    }
}

/// The admin table's status column for one volume (upstream `up2k.volstate`).
fn volstate(s: &fp_db::VolStatus) -> String {
    use fp_db::ScanState as S;
    match s.state {
        S::Queued => "online (scan pending)".to_owned(),
        S::Scanning => "busy (indexing folders)".to_owned(),
        S::Tagging => format!("online ({} pending tags)", s.untagged),
        S::Hashing => format!("busy (hashing files, {} pending)", s.unhashed),
        S::Verifying => match &s.hashing {
            Some(h) => format!(
                "busy (verifying hashes, {} of {})",
                h.files_done, h.files_total
            ),
            None => "busy (verifying hashes)".to_owned(),
        },
        S::Deduping => "busy (sharing duplicate files)".to_owned(),
        S::Idle => "online, idle".to_owned(),
        S::Failed => format!(
            "OFFLINE ({})",
            s.last_error.as_deref().unwrap_or("scan failed")
        ),
    }
}

/// The control panel's admin block: per-volume status (`vstate`, keyed like `avol`) and the queue
/// counters. Only for accounts that administer something (as upstream); `None` = no indexer.
struct AdminState {
    vstate: std::collections::BTreeMap<String, String>,
    scanning: bool,
    hashq: u64,
    tagq: u64,
}

fn admin_state(st: &AppState, avol: &[String]) -> Option<AdminState> {
    let ix = st.indexer.as_ref()?;
    let mut vstate = std::collections::BTreeMap::new();
    for mp in avol {
        if let Some(s) = ix.volume_status(mp.trim_matches('/')) {
            vstate.insert(mp.clone(), volstate(&s));
        }
    }
    let all = ix.status();
    let busy = all.values().any(|s| {
        matches!(
            s.state,
            fp_db::ScanState::Scanning | fp_db::ScanState::Queued
        )
    });
    Some(AdminState {
        vstate,
        scanning: busy,
        hashq: all.values().map(|s| s.unhashed).sum(),
        tagq: all.values().map(|s| s.untagged).sum(),
    })
}

/// The control panel's downloads table (upstream `tx_mounts`' `dls` loop).
fn download_rows(st: &AppState, ctx: &Ctx) -> Vec<XferRow> {
    use crate::downloads::{humansize, s2hms};
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let rows = st.downloads.visible(ctx).unwrap_or_default();
    rows.into_iter()
        .map(|d| {
            let td = (now - d.t0).max(0.1);
            // a hidden name (dl-list) arrives as an empty last component and stays empty
            let (rd, name) = d.path.rsplit_once('/').unwrap_or(("", d.path.as_str()));
            let (dir, dir_name) = folder_cells(rd);
            let (eta, pct) = if d.size > 0 && d.sent > 0 {
                let rate = d.sent as f64 / td;
                (
                    s2hms(d.size.saturating_sub(d.sent) as f64 / rate),
                    (100 * d.sent / d.size).to_string(),
                )
            } else {
                ("--".to_owned(), "--".to_owned())
            };
            XferRow {
                pct,
                sent: Some(humansize(d.sent as f64)),
                speed: format!("{}/s", humansize(d.sent as f64 / td)),
                eta,
                idle: s2hms(now - d.t1),
                dir,
                dir_name,
                file: name.to_owned(),
            }
        })
        .collect()
}

/// HTML-escape (upstream's `html_escape` with `crlf=True`).
pub(crate) fn hesc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#x27;"),
            '\r' => o.push_str("&#13;"),
            '\n' => o.push_str("&#10;"),
            c => o.push(c),
        }
    }
    o
}

/// How a sign-in attempt ended; one reply per case (see [`login_reply`]).
enum LoginOutcome {
    SignedIn(fp_config::UserName),
    NoPassword,
    Refused(fp_auth::AuthError),
}

/// The sign-in form's answer. API callers (the app sends `Accept: application/json`) get
/// `{ok, msg, reason, retryAfter?, acct?}` so the form can tell a typo from a ban; others the
/// text. A refusal is never a ban strike of its own (`ban-pw` already counted it), and a ban
/// says how long it lasts (also as `Retry-After`).
fn login_reply(ctx: &Ctx, outcome: &LoginOutcome) -> Response {
    use axum::http::StatusCode;
    let (status, reason, msg, retry) = match outcome {
        LoginOutcome::SignedIn(_) => (StatusCode::OK, "ok", "login ok".to_owned(), None),
        LoginOutcome::NoPassword => (
            StatusCode::BAD_REQUEST,
            "no-password",
            "no password given".to_owned(),
            None,
        ),
        LoginOutcome::Refused(fp_auth::AuthError::WrongPassword { .. }) => (
            StatusCode::UNAUTHORIZED,
            "wrong-password",
            "wrong password".to_owned(),
            None,
        ),
        // share passwords are never checked by the sign-in form (authenticate_visitor), so
        // this cannot happen there; answered like the share's own limit if it ever does
        LoginOutcome::Refused(fp_auth::AuthError::ShareThrottled { retry_after, .. }) => {
            let secs = retry_after.as_secs().max(1);
            (
                StatusCode::TOO_MANY_REQUESTS,
                "throttled",
                format!("too many wrong passwords; try again in {secs} s"),
                Some(secs),
            )
        }
        LoginOutcome::Refused(fp_auth::AuthError::Banned { remaining, .. }) => {
            // at least a second: "wait 0 s" reads like a bug
            let secs = remaining.as_secs().max(1);
            (
                StatusCode::FORBIDDEN,
                "banned",
                format!(
                    "too many wrong passwords; try again in {}",
                    fp_log::human::duration(std::time::Duration::from_secs(secs))
                ),
                Some(secs),
            )
        }
    };
    let mut r = if ctx.api {
        let mut j = serde_json::json!({ "ok": status.is_success(), "msg": msg, "reason": reason });
        if let Some(s) = retry {
            j["retryAfter"] = s.into();
        }
        if let LoginOutcome::SignedIn(u) = outcome {
            j["acct"] = u.as_str().into();
        }
        axum::Json(j).into_response()
    } else {
        format!("{msg}\n").into_response()
    };
    *r.status_mut() = status;
    if let Some(s) = retry
        && let Ok(v) = axum::http::HeaderValue::from_str(&s.to_string())
    {
        r.headers_mut().insert(header::RETRY_AFTER, v);
    }
    r.extensions_mut().insert(crate::strikes::NoStrike);
    r
}

/// POST `act=login`: `uname` + password, or the password alone (upstream's form fields:
/// `uname`, `cppwd`). Verified by the same rules as `?pw=` and Basic, bans included; success
/// starts a session and sets its cookie (any stale one is replaced, see `Ctx::apply_cookie`).
pub async fn login(
    ctx: &Arc<Ctx>,
    mut mp: multer::Multipart<'static>,
) -> Result<Response, ApiError> {
    let (mut uname, mut pw) = (String::new(), String::new());
    while let Some(f) = crate::write::next_field(&mut mp).await? {
        match f.name() {
            Some("uname") => uname = crate::write::text_field(f, 256).await?,
            Some("cppwd") => pw = crate::write::text_field(f, 1024).await?,
            _ => {} // uhash: upstream's client-side hint, unused
        }
    }
    if pw.is_empty() {
        return Ok(login_reply(ctx, &LoginOutcome::NoPassword));
    }
    let _permit = crate::ctx::auth_permit().await;
    let c = ctx.clone();
    let res = blocking(move || {
        let auth = &c.snap.auth;
        Ok(auth
            .verify_login(c.client_ip, Some(&uname), &pw)
            .map(|u| (u.clone(), auth.login(u))))
    })
    .await?;
    let (outcome, cookie) = match res {
        Ok((u, issued)) => {
            tracing::info!(user = u.as_str(), ip = %ctx.client_ip, "login (form)");
            (
                LoginOutcome::SignedIn(u),
                crate::ctx::CookieOut::issued(&issued),
            )
        }
        Err(e) => {
            let _ = ApiError::from(e.clone()); // logs it, as for every refused credential
            (LoginOutcome::Refused(e), crate::ctx::CookieOut::Keep)
        }
    };
    let mut r = login_reply(ctx, &outcome);
    if let Some(v) = ctx.cookie_header(&cookie) {
        r.headers_mut().append(header::SET_COOKIE, v);
    }
    Ok(r)
}

/// POST `act=chpw` (field `pw`, from the control panel): the signed-in account sets a new
/// password (a cross-site form never gets here: `cors::check` in `dispatch`). Success ends the account's other sessions and starts a new one
/// for this browser. A "password is taken" answer counts as a failed login for bans: it tells
/// that some account uses that password.
pub async fn chpw(
    ctx: &Arc<Ctx>,
    mut mp: multer::Multipart<'static>,
) -> Result<Response, ApiError> {
    // A token acts for its owner, but changing the account password (or signing the owner out
    // everywhere, below) is the account holder's own interactive act, like managing tokens.
    if ctx.via == fp_auth::Via::Token {
        return Err(ApiError::Forbidden);
    }
    use axum::http::StatusCode;
    let mut pw = String::new();
    while let Some(f) = crate::write::next_field(&mut mp).await? {
        if f.name() == Some("pw") {
            pw = crate::write::text_field(f, 1024).await?;
        }
    }
    let _permit = crate::ctx::auth_permit().await;
    let c = ctx.clone();
    let res = blocking(move || Ok(c.snap.auth.change_password(c.id.user.as_ref(), &pw))).await?;
    match res {
        Ok(()) => {
            // `ban-pwc`: many changes from one client in a short time (no detail: the repeat
            // filter would need the password in memory)
            let bans = &ctx.snap.auth.state().bans;
            if bans
                .strike(ctx.client_ip, fp_auth::bans::Strike::PasswordChange, None)
                .is_some()
            {
                tracing::warn!(ip = %ctx.client_ip, "banned: too many password changes (ban-pwc)");
            }
            let u = ctx
                .id
                .user
                .clone()
                .ok_or(ApiError::Internal("chpw without a user".into()))?;
            let c = ctx.clone();
            let issued = blocking(move || Ok(c.snap.auth.login(u))).await?;
            let out = crate::ctx::CookieOut::issued(&issued);
            let mut r = msg(ctx, StatusCode::OK, "new password OK");
            if let Some(v) = ctx.cookie_header(&out) {
                r.headers_mut().append(header::SET_COOKIE, v);
            }
            Ok(r)
        }
        Err(e) => {
            if e == fp_auth::chpw::ChpwError::Taken {
                ctx.snap.auth.state().bans.fail(ctx.client_ip);
            }
            tracing::info!(user = ?ctx.id.user.as_ref().map(|u| u.as_str()), "chpw refused: {e}");
            Ok(msg(ctx, StatusCode::BAD_REQUEST, &e.to_string()))
        }
    }
}

/// POST `act=logout`: upstream's "log out everywhere" — every session of the signed-in account
/// ends (upstream's `forget_session`). With the field `scope=device` only this browser's session
/// ends (the app's "log out"). Either way this browser's cookie is cleared.
pub async fn logout(
    ctx: &Arc<Ctx>,
    mut mp: multer::Multipart<'static>,
) -> Result<Response, ApiError> {
    // Tokens may not end their owner's browser sessions (see `chpw`).
    if ctx.via == fp_auth::Via::Token {
        return Err(ApiError::Forbidden);
    }
    let mut device_only = false;
    while let Some(f) = crate::write::next_field(&mut mp).await? {
        if f.name() == Some("scope") {
            device_only = crate::write::text_field(f, 16).await? == "device";
        }
    }
    let c = ctx.clone();
    let ended = blocking(move || {
        let mut n = 0;
        if let Some(tok) = c.session_cookie() {
            c.snap.auth.logout(&tok);
            n = 1;
        }
        if !device_only && let Some(u) = &c.id.user {
            n += c.snap.auth.logout_everywhere(u);
        }
        Ok(n)
    })
    .await?;
    let mut r = if ctx.api {
        axum::Json(serde_json::json!({ "ok": true, "msg": "logged out", "sessions": ended }))
            .into_response()
    } else {
        "logged out\n".into_response()
    };
    if let Some(v) = ctx.cookie_header(&crate::ctx::CookieOut::Clear) {
        r.headers_mut().append(header::SET_COOKIE, v);
    }
    Ok(r)
}

/// `?h` (`?h&j`): the control panel as JSON, for the built-in app and scripts.
pub async fn control_panel(st: &AppState, ctx: &Arc<Ctx>) -> Result<Response, ApiError> {
    use fp_vfs::Perms;
    let vfs = &ctx.snap.vfs;
    let (mut rvol, mut wvol, mut avol) = (Vec::new(), Vec::new(), Vec::new());
    for v in vfs.volumes() {
        let p = v.perms(&ctx.id);
        let vp = v.vpath.as_str();
        let shown = if vp.is_empty() {
            "/".to_owned()
        } else {
            format!("/{vp}/")
        };
        if p.contains(Perms::READ) {
            rvol.push(shown.clone());
        }
        if p.contains(Perms::WRITE) {
            wvol.push(shown.clone());
        }
        if p.contains(Perms::ADMIN) {
            avol.push(shown);
        }
    }
    // this account's unfinished uploads
    let me = ctx.id.user.as_ref().map(|u| u.as_str().to_owned());
    // anonymous uploads are matched by IP, which an untrusted proxy makes shared: none then
    let ip = ctx.ip_for_matching();
    let ups: Vec<XferRow> = st
        .up2k
        .unfinished()
        .into_iter()
        .filter(|u| match &me {
            Some(m) => u.up_by.as_deref() == Some(m.as_str()),
            None => u.up_by.is_none() && ip.as_deref() == Some(u.up_ip.as_str()),
        })
        .filter_map(|u| {
            let vol = vfs.volumes().find(|v| v.root == u.root)?;
            let (dir, dir_name) = folder_cells(&fp_vfs::join_rel(vol.vpath.as_str(), &u.dir));
            // speed / eta / idle are not tracked per upload (upstream prints `--` too)
            Some(XferRow {
                pct: format!("{}%", u.percent()),
                sent: None,
                speed: "--".to_owned(),
                eta: "--".to_owned(),
                idle: "--".to_owned(),
                dir,
                dir_name,
                file: u.name.clone(),
            })
        })
        .collect();
    let g = &ctx.snap.config.global;
    let adm = if avol.is_empty() {
        None
    } else {
        admin_state(st, &avol)
    };
    // `?h&j`: the control panel's facts as JSON, for the built-in app
    {
        let dls = download_rows(st, ctx);
        let stats: Vec<(&str, String)> = adm.as_ref().map_or_else(Vec::new, |a| {
            vec![
                ("scanning", if a.scanning { "yes" } else { "no" }.to_owned()),
                ("hash-q", a.hashq.to_string()),
                ("tag-q", a.tagq.to_string()),
            ]
        });
        let vols: Vec<serde_json::Value> = avol
            .iter()
            .map(|v| {
                let status = adm
                    .as_ref()
                    .and_then(|a| a.vstate.get(v))
                    .cloned()
                    .unwrap_or_default();
                // `ix`: the indexer's full status of this volume (fileparty's app; upstream has
                // only the `status` words)
                let ix = st
                    .indexer
                    .as_ref()
                    .and_then(|i| i.volume_status(v.trim_matches('/')));
                serde_json::json!({ "vp": v, "status": status, "ix": ix })
            })
            .collect();
        let shown = |vis: bool, on: bool| vis.then_some(on);
        Ok(axum::Json(serde_json::json!({
            "acct": ctx.id.user.as_ref().map_or("", |u| u.as_str()),
            "msg": if ctx.ip_is_ambiguous() { "NOTE: serverlog has a message regarding your reverse-proxy config" } else { "" },
            "stats": stats,
            // what holds the indexer back right now, in words (admins only)
            "ixheld": adm.as_ref().and(st.indexer.as_ref()).and_then(|i| i.held()),
            "vols": vols,
            "ups": ups,
            "dls": dls,
            "browse": rvol,
            "upload": wvol,
            "admin": !avol.is_empty(),
            "k304": shown(g.stock.k304 != fp_config::Switch304::Hidden, crate::cache304::k304(st, &ctx.headers)),
            "no304": shown(g.stock.no304 != fp_config::Switch304::Hidden, crate::cache304::no304(st, &ctx.headers)),
            // admins always see it; `ver` shows it to everyone
            "version": if g.stock.show_version || !avol.is_empty() { fp_log::version() } else { "" },
            "chpw": ctx.snap.auth.chpw_enabled() && ctx.id.user.is_some(),
            "tokens": ctx.snap.auth.state().tokens.enabled(),
            // for the app's sign-in view: a password form only makes sense with accounts; an
            // IdP identity signs out at the IdP's portal
            "auth": {
                "via": ctx.via.as_str(),
                "accounts": ctx.snap.auth.has_accounts(),
                "idp": ctx.snap.auth.idp_enabled(),
                "persistent": ctx.snap.auth.state().sessions.persistent(),
            },
        }))
        .into_response())
    }
}

/// A browser navigation (`Sec-Fetch-Dest: document`), as opposed to `fetch()` (`empty`): URLs
/// that answer JSON to the app (`?shares`, `?h`) hand a navigation the app itself.
pub(crate) fn is_navigation(ctx: &Ctx) -> bool {
    ctx.headers
        .get("sec-fetch-dest")
        .is_some_and(|v| v == "document")
}
