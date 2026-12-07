//! Method + query-flag dispatch over the single `/<vpath>` URL space.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use fp_vfs::{Node, Perms, VfsError};

use crate::ctx::Ctx;
use crate::error::ApiError;
use crate::{
    AppState, access, archive, dav, file, fsops, listing, ls_text, search, shares, thumb, upload,
    wopi, write,
};

pub async fn dispatch(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request<Body>,
) -> Response {
    // someone is using the server: the indexer keeps off the disks for a moment
    if let Some(ix) = &st.indexer {
        ix.touch();
    }
    let snap = st.snap.load_full();
    let (parts, body) = req.into_parts();
    let head = parts.method == Method::HEAD;
    // the app's files for share pages: public, before any authentication (share_visit.rs)
    if let Some(resp) = crate::share_visit::asset(&snap, &parts) {
        return resp;
    }
    let ctx = match Ctx::build(snap.clone(), &parts, peer).await {
        Ok(c) => Arc::new(c),
        Err((e, json)) => {
            let mut resp = e.into_response_for(json);
            // a refused share password (401, 429) is hardened like every share answer
            if crate::share_visit::under_prefix(&snap, parts.uri.path()) {
                crate::share_visit::harden(resp.headers_mut(), true);
            }
            // a request we could not even read: its path only (the query may hold a password)
            let skip = st.snap.load().config.global.log.skip_url.clone();
            return match access::start(
                skip.as_ref(),
                peer.ip(),
                None,
                parts.method.as_str(),
                parts.uri.path(),
            ) {
                Some(rec) => rec.response(resp, head),
                None => resp,
            };
        }
    };
    // The query is rebuilt without `pw`: passwords never reach the log (upstream logs them).
    let rec = access::start(
        ctx.snap.config.global.log.skip_url.as_ref(),
        ctx.client_ip,
        ctx.signed_in().then(|| ctx.acct()),
        parts.method.as_str(),
        // the path as sent (percent-encoded, trailing slash kept): what the client asked for
        &format!("{}{}", parts.uri.path(), ctx.query_suffix()),
    );
    let body = match &rec {
        Some(r) => r.request(body),
        None => body,
    };
    // the office editor's calls (only when `wopi` is on; a volume at /wopi stays reachable
    // otherwise)
    let wopi_rest = st
        .wopi
        .as_ref()
        .and(ctx.vpath.as_str().strip_prefix("wopi/files/"))
        .map(str::to_owned);
    let result = if let crate::cors::Verdict::Foreign(origin) =
        crate::cors::check(&ctx, &parts.method)
    {
        tracing::warn!(
            ip = %ctx.client_ip,
            origin,
            host = crate::write::host(&ctx),
            "cors-reject {}: Origin does not match the host (if this is not an attack, check that the reverse proxy passes Host and Origin unchanged, or list the origin in `acao`)",
            parts.method
        );
        Err(ApiError::Rejected(
            StatusCode::FORBIDDEN,
            "rejected by cors-check (see fileserver log)".into(),
        ))
    } else if let Err(e) = if ctx.in_share() {
        // management is refused under the share prefix (share_visit.rs)
        crate::share_visit::admit(&ctx.query)
    } else {
        Ok(())
    } {
        Err(e)
    } else {
        match (wopi_rest, parts.method.as_str()) {
            (Some(rest), m @ ("GET" | "POST")) => {
                wopi::api(&st, &ctx, &rest, m == "POST", body).await
            }
            (Some(_), _) => Err(ApiError::MethodNotAllowed),
            (None, m) => match m {
                "GET" | "HEAD" => get_any(&st, &ctx, head).await,
                "POST" => post(&st, &ctx, body).await,
                "PUT" => write::put(&st, &ctx, body).await,
                "DELETE" => dav::delete(&st, &ctx).await,
                "OPTIONS" => Ok(dav::options()),
                "PROPFIND" => dav::propfind(&st, &ctx, body).await,
                "PROPPATCH" => dav::proppatch(&ctx, body).await,
                "MKCOL" => dav::mkcol(&st, &ctx, body).await,
                "COPY" => dav::copy_or_move(&st, &ctx, false).await,
                "MOVE" => dav::copy_or_move(&st, &ctx, true).await,
                "LOCK" => dav::lock(&st, &ctx, body).await,
                "UNLOCK" => dav::unlock(&st, &ctx).await,
                _ => Err(ApiError::MethodNotAllowed),
            },
        }
    };
    let mut resp = result.unwrap_or_else(|e| e.into_response_for(ctx.api));
    // old links to the previous UI (`/ui/#/music/`, bookmarks and old share links): where
    // no `/ui` exists, the app is served there and moves the `#/…` path to the real one
    if resp.status().is_client_error()
        && parts.method == Method::GET
        && ctx.vpath.as_str() == "ui"
        && !ui_exists(&ctx)
        && crate::pages::is_navigation(&ctx)
        && crate::spa::available()
    {
        resp = crate::spa::app(&ctx, false);
    }
    // A browser opening a folder it may not see yet (401: signing in may help) gets the app,
    // which shows its sign-in form, instead of a bare "sign in required" text page with no way
    // to sign in. Still a 401, so nothing caches it as the folder. Share links are left to the
    // share routing (their own password prompt).
    if resp.status() == StatusCode::UNAUTHORIZED
        && parts.method == Method::GET
        && !ctx.api
        && crate::pages::is_navigation(&ctx)
        && ctx.snap.vfs.share_part(&ctx.vpath).is_none()
        && crate::spa::available()
    {
        let mut app = crate::spa::app(&ctx, false);
        // only a full page becomes the 401: a 304 (the browser has this app cached) must stay
        // a 304, or a reload shows a blank page (a 401 with an empty body)
        if app.status() == StatusCode::OK {
            *app.status_mut() = StatusCode::UNAUTHORIZED;
        }
        resp = app;
    }
    crate::strikes::count(&ctx, &resp);
    // Most WebDAV clients (and curl, rclone) send credentials only after a challenge. Browsers
    // always send `Sec-Fetch-Mode`, and must never see the Basic dialog: they sign in with the UI.
    if resp.status() == StatusCode::UNAUTHORIZED && !ctx.headers.contains_key("sec-fetch-mode") {
        resp.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            axum::http::HeaderValue::from_static("Basic realm=\"copyparty\", charset=\"UTF-8\""),
        );
    }
    if ctx.in_share() {
        if crate::share_visit::wants_app_instead(&ctx, &parts.method, &resp) {
            resp = crate::spa::app(&ctx, false);
        }
        let is_app = resp.headers().contains_key(header::CONTENT_SECURITY_POLICY);
        crate::share_visit::harden(resp.headers_mut(), !is_app);
    }
    ctx.apply_cookie(&mut resp);
    // the visited share's unlock cookie (share realm only; never the session cookie)
    if let Some(c) = ctx.unlock_cookie.clone() {
        resp.headers_mut().append(header::SET_COOKIE, c);
    }
    match rec {
        Some(r) => r.response(resp, head),
        None => resp,
    }
}

/// Whether `/ui` means something here: a volume mounted there, or a real `ui` entry in the
/// volume covering it. Only otherwise is it the old UI's address (see `dispatch`).
fn ui_exists(ctx: &Ctx) -> bool {
    match ctx.snap.vfs.lookup(&ctx.vpath) {
        Node::Volume { vol, rem } => {
            rem.as_str().is_empty() || vol.root.join(rem.as_str()).symlink_metadata().is_ok()
        }
        Node::Virtual => ctx
            .snap
            .vfs
            .volumes()
            .any(|v| v.vpath.as_str().starts_with("ui/")),
    }
}

/// POST, dispatched like upstream: search, the file operations, then by content type (JSON =
/// up2k handshake, octet-stream with up2k headers = a chunk).
async fn post(st: &AppState, ctx: &Arc<Ctx>, body: Body) -> Result<Response, ApiError> {
    if let Some(msg) = ctx.query.get("smsg") {
        return Ok(smsg(ctx, msg));
    }
    if ctx.query.has("share") {
        let bytes = axum::body::to_bytes(body, 1 << 20)
            .await
            .map_err(|_| ApiError::TooLarge)?;
        return shares::create(st, ctx, &bytes).await;
    }
    if ctx.query.has("eshare") {
        return shares::edit(st, ctx).await;
    }
    if ctx.query.has("move") {
        return fsops::move_or_copy(st, ctx, false).await;
    }
    if ctx.query.has("copy") {
        return fsops::move_or_copy(st, ctx, true).await;
    }
    if ctx.query.has("srch") {
        let bytes = axum::body::to_bytes(body, search::MAX_BODY)
            .await
            .map_err(|_| ApiError::TooLarge)?;
        return search::srch(ctx, &bytes).await;
    }
    let ctype = ctx
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ["application/json", "text/plain"]
        .iter()
        .any(|t| ctype.contains(t))
    {
        let bytes = axum::body::to_bytes(body, upload::MAX_HANDSHAKE)
            .await
            .map_err(|_| ApiError::TooLarge)?;
        if ctx.query.has("delete") {
            let list: Vec<String> = serde_json::from_slice(&bytes)
                .map_err(|_| ApiError::BadRequest("delete: expected a JSON list of paths"))?;
            return fsops::delete(st, ctx, Some(list)).await;
        }
        // upstream also takes a hash search as a JSON body with a `srch` key
        if serde_json::from_slice::<serde_json::Value>(&bytes)
            .is_ok_and(|v| v.get("srch").is_some())
        {
            return search::srch(ctx, &bytes).await;
        }
        return upload::handshake(st, ctx, &bytes).await;
    }
    if ctx.query.has("delete") {
        return fsops::delete(st, ctx, None).await;
    }
    if ctype.contains("multipart/form-data") {
        return write::multipart(st, ctx, body).await;
    }
    if ctx.headers.contains_key("x-up2k-hash") {
        return upload::chunk(st, ctx, body).await;
    }
    Err(ApiError::MethodNotAllowed)
}

/// `POST ?smsg=…`: a message to the server log (upstream's "message to serverlog"; its `xm`
/// hooks are not ported). POST only, as upstream's default `--smsg POST` (a GET would let any
/// page make a visitor's browser write to the log). Quoted and cut to 4 KiB, so a message can
/// neither forge log lines nor flood the log; answered 202 "k" as upstream.
fn smsg(ctx: &Ctx, msg: &str) -> Response {
    let cut = match msg.char_indices().nth(4096) {
        Some((i, _)) => &msg[..i],
        None => msg,
    };
    tracing::info!(
        ip = %ctx.client_ip,
        user = ctx.acct(),
        len = msg.len(),
        "smsg @ {}: {:?}",
        ctx.vpath,
        cut
    );
    (StatusCode::ACCEPTED, "k").into_response()
}

/// Run blocking filesystem work for a request on the blocking pool.
async fn blocking<T: Send + 'static>(
    ctx: &Arc<Ctx>,
    f: impl FnOnce(&Ctx) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let ctx = ctx.clone();
    crate::run::blocking(move || f(&ctx)).await
}

pub(crate) fn missing(ctx: &Ctx, needed: Perms) -> ApiError {
    ApiError::from_vfs(VfsError::Forbidden { needed }, ctx.signed_in())
}

async fn get_any(st: &AppState, ctx: &Arc<Ctx>, head: bool) -> Result<Response, ApiError> {
    let q = &ctx.query;
    if ctx.vpath.is_root() {
        if let Some(v) = q.get("setck") {
            return Ok(crate::cache304::setck(v, q.has("cc")));
        }
        if q.has("reset") {
            return Ok(crate::cache304::reset(&ctx.headers));
        }
        // admin actions of the control panel (phase 9; upstream's, minus what has no meaning here)
        if q.has("scan") || q.has("stack") || q.has("idp") || q.has("reload") {
            return crate::admin::get(st, ctx).await;
        }
        if q.has("dls") {
            // upstream answers an empty list when dl-list hides the table from this viewer
            let rows = st.downloads.visible(ctx).unwrap_or_default();
            return Ok(axum::Json(rows).into_response());
        }
    }
    if q.has("wopi") && st.wopi.is_some() {
        return wopi::launch(st, ctx).await;
    }
    // the control panel for browsers (the JSON flavour, `?h&j`, comes with phase 9)
    if q.has("h") && (!ctx.api || q.has("j")) {
        // a browser opening `?h` gets the app (it opens its control panel); everything else JSON
        if crate::pages::is_navigation(ctx) && !q.has("j") && crate::spa::available() {
            return Ok(crate::spa::app(ctx, head));
        }
        return crate::pages::control_panel(st, ctx).await;
    }
    if q.has("ups") {
        return fsops::ups(st, ctx).await;
    }
    if q.has("ru") {
        return fsops::recent(st, ctx).await;
    }
    if q.has("shares") {
        // a browser opening `?shares` gets the app (it opens its shares tab)
        if crate::pages::is_navigation(ctx) && !ctx.api && crate::spa::available() {
            return Ok(crate::spa::app(ctx, head));
        }
        return shares::list(st, ctx).await;
    }
    if q.has("tree") {
        return Ok(axum::Json(blocking(ctx, listing::tree).await?).into_response());
    }
    if let Some(v) = q.get("ls") {
        let ls = blocking(ctx, listing::build).await?;
        return Ok(match ls_text::TextStyle::from_query(v) {
            Some(style) => text_listing(&ls, style),
            None => axum::Json(ls).into_response(),
        });
    }

    if ctx.snap.vfs.above_volumes(&ctx.vpath) {
        // Above every volume: only the mount points can be shown.
        if q.has("th") {
            return Ok(thumb::placeholder("", true));
        }
        // a browser gets the app here too (it lists the mount points through `?ls`)
        if !q.has("b") && !ctx.api && crate::pages::is_navigation(ctx) && crate::spa::available() {
            return Ok(crate::spa::app(ctx, head));
        }
        return folder_page(ctx).await;
    }
    let r = ctx.resolve(Perms::empty())?;
    let r2 = r.clone();
    let is_dir = tokio::task::spawn_blocking(move || r2.metadata().map(|m| m.is_dir()))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map_err(ApiError::from_io)?;

    if q.has("th") {
        return thumb::serve(st, ctx, r, is_dir).await;
    }
    if !is_dir {
        if !r.perms.contains(Perms::GET) {
            return Err(missing(ctx, Perms::GET));
        }
        if q.has("zls") {
            return blocking(ctx, move |_| archive::zls(&r)).await;
        }
        if let Some(inner) = q.get("zget") {
            if inner.is_empty() {
                return Err(ApiError::BadRequest("zget needs an inner path"));
            }
            return archive::zget(r, inner.to_owned()).await;
        }
        if let Some(v) = q.get("tail") {
            return crate::tail::serve(ctx, r, v).await;
        }
        // `?edit` in a browser (the home dashboard's Notes widget frames README.md?edit): the
        // app, which opens the file in its editor (route.js `pendingView`)
        if (q.has("edit") || q.has("edit2"))
            && crate::pages::is_navigation(ctx)
            && crate::spa::available()
        {
            return Ok(crate::spa::app(ctx, head));
        }
        let o = file::Opts {
            head,
            download: q.has("dl"),
            as_text: q.has("txt"),
        };
        return serve_tracked(st, ctx, r, o).await;
    }

    // A folder. Browsers need the trailing slash for relative links; API calls never get a redirect.
    if !ctx.trailing_slash && !ctx.api && !ctx.vpath.is_root() {
        let loc = format!(
            "{}/{}",
            listing::quotep(&ctx.vpath.to_string()),
            ctx.query_suffix()
        );
        return Ok((StatusCode::FOUND, [(header::LOCATION, loc)]).into_response());
    }
    if let Some(fmt) = fp_archive::Format::from_query(q.get("zip"), q.get("tar")) {
        return archive::folder(st, ctx, fmt).await;
    }
    // `h`: a folder with an index.html serves it.
    if r.perms.contains(Perms::HTML) && !q.has("b") {
        let idx = ctx
            .vpath
            .join("index.html")
            .map_err(|_| ApiError::NotFound)?;
        if let Ok(ri) = ctx.snap.vfs.resolve(&idx, &ctx.id, Perms::GET) {
            let o = file::Opts {
                head,
                download: false,
                as_text: false,
            };
            match serve_tracked(st, ctx, ri, o).await {
                Err(ApiError::NotFound) => {}
                other => return other,
            }
        }
    }
    if !r.perms.contains(Perms::READ) {
        return Err(missing(ctx, Perms::READ));
    }
    if q.has("b") {
        return folder_page(ctx).await;
    }
    // upstream: terminal clients get the coloured text listing instead of the HTML browser
    let ua = ctx
        .headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok());
    if let Some(style) = ua.and_then(ls_text::TextStyle::for_user_agent) {
        let ls = blocking(ctx, listing::build).await?;
        return Ok(text_listing(&ls, style));
    }
    if crate::spa::available() {
        Ok(crate::spa::app(ctx, head))
    } else {
        // no app built into this binary (a build without web/dist): say so; the API still works
        Ok((
            StatusCode::NOT_FOUND,
            "this fileparty was built without its web UI (build web/ first); the API works as usual\n",
        )
            .into_response())
    }
}

fn text_listing(ls: &listing::Ls, style: ls_text::TextStyle) -> Response {
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        ls_text::render(ls, style),
    )
        .into_response()
}

/// [`file::serve`], listed among the active downloads when it is a big one (not for HEAD).
async fn serve_tracked(
    st: &AppState,
    ctx: &Arc<Ctx>,
    r: fp_vfs::Resolved,
    o: file::Opts,
) -> Result<Response, ApiError> {
    let (vol, head) = (r.vol.vpath.clone(), o.head);
    let resp = file::serve(r, &ctx.headers, o).await?;
    if head {
        return Ok(resp);
    }
    Ok(st
        .downloads
        .track(ctx, &vol, crate::downloads::What::File, resp))
}

/// The basic HTML folder page (`?b`, for clients without JavaScript).
async fn folder_page(ctx: &Arc<Ctx>) -> Result<Response, ApiError> {
    let html = blocking(ctx, |c| {
        listing::build(c).map(|ls| listing::basic_html(c, &ls))
    })
    .await?;
    Ok(([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response())
}
