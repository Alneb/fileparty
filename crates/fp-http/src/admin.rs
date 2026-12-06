//! The control panel's admin actions (phase 9), for users with `a` on some volume:
//! - `?scan`: rescan every volume now (the indexer; upstream rescans the one volume, ours all,
//!   which is what the stock panel's button means in practice). A GET, like upstream's button
//!   link; it changes nothing but timing, so a cross-site trigger is harmless.
//! - `?stack`: upstream prints Python thread stacks; Rust has none to print, so this answers the
//!   process facts an admin would look for (threads, memory, uptime) and says so.
//! - `?reload=cfg`: 501 "restart to apply" for now (a live reload must re-attach the share
//!   database to the new VFS; see docs/API-COMPAT.md).
//! - `?idp` / `?idp=rm=<u>`: upstream's cache of IdP users for per-user volumes; fileparty has
//!   no such cache (IdP volumes are not supported), so the list is empty (`?j`: `[]`) and rm does
//!   nothing.

use std::sync::Arc;

use axum::response::{IntoResponse, Response};

use crate::ctx::Ctx;
use crate::{ApiError, AppState};

pub(crate) async fn get(st: &AppState, ctx: &Arc<Ctx>) -> Result<Response, ApiError> {
    if ctx.id.user.is_none() {
        return Err(ApiError::Unauthorized);
    }
    if !ctx.is_admin_somewhere() {
        return Err(ApiError::Forbidden);
    }
    let q = &ctx.query;
    if q.has("scan") {
        let Some(ix) = &st.indexer else {
            return Err(ApiError::Unavailable(
                "no index (start with e2ds to have one)".into(),
            ));
        };
        ix.rescan_now();
        tracing::info!(ip = %ctx.client_ip, "admin: rescan of every volume requested");
        return Ok("rescanning every volume\n".into_response());
    }
    if q.has("reload") {
        // A live reload must rebuild the VFS *with* the share database attached (main.rs does
        // that once at startup); swapping in a bare snapshot would drop every share. Until that
        // path exists: say what to do instead.
        return Err(ApiError::Rejected(
            axum::http::StatusCode::NOT_IMPLEMENTED,
            "config reload is not supported yet: restart the service to apply config changes \
             (e.g. systemctl restart fileparty)"
                .into(),
        ));
    }
    if q.has("stack") {
        let status = tokio::fs::read_to_string("/proc/self/status")
            .await
            .unwrap_or_default();
        let pick = |k: &str| {
            status
                .lines()
                .find(|l| l.starts_with(k))
                .map_or("?".to_owned(), |l| l[k.len()..].trim().to_owned())
        };
        let text = format!(
            "fileparty has no thread stacks to print (upstream shows Python's); the process:\n\
             threads: {}\nresident memory: {}\npeak resident memory: {}\nuptime: {:.0?}\n",
            pick("Threads:"),
            pick("VmRSS:"),
            pick("VmHWM:"),
            st.counters.uptime()
        );
        return Ok(text.into_response());
    }
    // ?idp, ?idp=rm=<user>: nothing cached here
    if ctx.api || q.has("j") {
        return Ok(axum::Json(serde_json::json!([])).into_response());
    }
    Ok("no IdP user cache in fileparty (per-user IdP volumes are not supported)\n".into_response())
}
