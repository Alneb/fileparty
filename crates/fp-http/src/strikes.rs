//! Ban strikes for 403 / 404 / 422 replies (upstream `reply()` → `cbonk`), counted once per
//! request in `dispatch`, after the handler, so every route is covered.
//!
//! Rules, as upstream:
//! - 404 counts only for clients that may GET here but not list (`g`/`G`/`h`): they are the ones
//!   who could probe for names; a client that can list sees what exists;
//! - a 422 carrying [`NoStrike`] (retry-later replies) does not count;
//! - a path matching `sus-urls` counts against `ban-url` instead, when that limit is the stricter;
//! - a path matching `nonsus-urls` (favicon, robots.txt, `.well-known`) never counts for
//!   403/404 (it still does for 422);
//! - `dont-ban` exempts clients at or above an access level;
//! - repeating the same path does not count again (the repeat filter in `fp_auth::bans`).

use axum::http::StatusCode;
use axum::response::Response;
use fp_auth::bans::Strike;
use fp_config::global::DontBan;
use fp_vfs::Perms;

use crate::ctx::Ctx;

/// Response extension: this error reply is not an offence.
#[derive(Debug, Clone, Copy)]
pub(crate) struct NoStrike;

pub(crate) fn count(ctx: &Ctx, resp: &Response) {
    let kind = match resp.status() {
        StatusCode::NOT_FOUND => Strike::NotFound,
        StatusCode::FORBIDDEN => Strike::Forbidden,
        StatusCode::UNPROCESSABLE_ENTITY => Strike::Invalid,
        _ => return,
    };
    if resp.extensions().get::<NoStrike>().is_some() {
        return;
    }
    let vfs = &ctx.snap.vfs;
    let here = vfs
        .resolve(&ctx.vpath, &ctx.id, Perms::empty())
        .map_or(Perms::empty(), |r| r.perms);
    if kind == Strike::NotFound && !(here.contains(Perms::GET) && !here.contains(Perms::READ)) {
        return;
    }
    let s = &ctx.snap.config.global.strikes;
    let exempt = match s.dont_ban {
        DontBan::Nobody => false,
        DontBan::Anyone => true,
        DontBan::SignedIn => ctx.id.user.is_some(),
        DontBan::AdminAnywhere => ctx.is_admin_somewhere(),
        DontBan::AdminHere => here.contains(Perms::ADMIN),
        DontBan::ReadWriteHere => here.contains(Perms::READ | Perms::WRITE),
    };
    if exempt {
        return;
    }
    let bans = &ctx.snap.auth.state().bans;
    let path = ctx.vpath.as_str();
    let mut kind = kind;
    if let (Some(url), Some(re)) = (bans.policy(Strike::SusUrl), &s.sus_urls)
        && bans
            .policy(kind)
            .is_none_or(|p| url.max_failures < p.max_failures)
        && re.0.is_match(path)
    {
        kind = Strike::SusUrl;
    }
    if kind != Strike::Invalid && s.nonsus_urls.as_ref().is_some_and(|re| re.0.is_match(path)) {
        return;
    }
    if let Some(ban) = bans.strike(ctx.client_ip, kind, Some(path)) {
        tracing::warn!(
            target: "security",
            "{} banned for {}: too many {kind:?} replies (ban-404/403/422/url), the last for {path}",
            ctx.client_ip,
            fp_log::human::duration(ban)
        );
    }
}
