//! Delete, move, copy, unpost, and the recent-upload lists (`?ups`, `?ru`).
//!
//! Permissions, as upstream: delete needs `d`; unpost needs `w` plus the index saying the caller
//! uploaded it recently; move needs `r`+`m` on the source and `w` on the target; copy needs `r`
//! on the source and `w` on the target. The filesystem work is [`fp_up2k::fsops`].

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fp_up2k::{Existing, Removed};
use fp_vfs::{Perms, Resolved, VPath};
use serde_json::{Value, json};

use crate::AppState;
use crate::ctx::Ctx;
use crate::error::ApiError;
use crate::listing::quotep;
use crate::upload::uploader;

/// Most entries a `?ups` / `?ru` reply carries (upstream: 2000 / 1000).
const UPS_MAX: usize = 2000;
const RU_MAX: usize = 1000;

use crate::run::blocking_busy as blocking;

/// A vpath from a query value or a JSON list: already decoded, leading `/` optional.
fn vpath_arg(s: &str) -> Result<VPath, ApiError> {
    VPath::parse(s.trim_start_matches('/')).map_err(|_| ApiError::BadRequest("bad target path"))
}

fn resolve(ctx: &Ctx, vp: &VPath, need: Perms) -> Result<Resolved, ApiError> {
    ctx.snap
        .vfs
        .resolve(vp, &ctx.id, need)
        .map_err(|e| ApiError::from_vfs(e, ctx.signed_in()))
}

/// [`fp_vfs::Vfs::scopes`] of the request path, indexed volumes only.
fn index_scopes(ctx: &Ctx, need: Perms) -> Vec<Resolved> {
    let mut v = ctx.snap.vfs.scopes(&ctx.vpath, &ctx.id, need);
    v.retain(|r| r.vol.flags.index);
    v
}

fn text(status: StatusCode, s: impl Into<String>) -> Response {
    (status, s.into()).into_response()
}

/// `POST ?delete[&unpost][&lim=N]`, the request path or a JSON list of vpaths.
pub async fn delete(
    st: &AppState,
    ctx: &Arc<Ctx>,
    list: Option<Vec<String>>,
) -> Result<Response, ApiError> {
    let unpost = ctx.query.has("unpost");
    let lim = match ctx.query.get("lim").filter(|v| !v.is_empty()) {
        None => None,
        Some(v) => Some(
            v.parse::<u64>()
                .map_err(|_| ApiError::BadRequest("lim: not a number"))?,
        ),
    }
    .filter(|&n| n > 0);
    let targets = match list {
        Some(l) => l
            .iter()
            .map(|s| vpath_arg(s))
            .collect::<Result<Vec<_>, _>>()?,
        None => vec![ctx.vpath.clone()],
    };
    let window = ctx.snap.config.global.unpost;
    // Unpost recognises the uploader partly by IP; behind a proxy missing from `xff-src` that IP
    // is shared by everyone behind it, so one client could unpost another's files (upstream: same
    // refusal, same text).
    if unpost && ctx.ip_is_ambiguous() {
        tracing::warn!(ip = %ctx.client_ip, "unpost was denied: the client-IP header came from a peer not in `xff-src`");
        return Err(ApiError::Rejected(
            StatusCode::FORBIDDEN,
            "the delete feature is disabled in server config".into(),
        ));
    }
    if unpost && window.is_zero() {
        return Err(ApiError::Rejected(
            StatusCode::BAD_REQUEST,
            "the unpost feature is disabled in server config".into(),
        ));
    }
    let msg = blocking(st, ctx, move |st, ctx| {
        let mut lim = lim;
        let mut total = Removed::default();
        for vp in &targets {
            if lim == Some(0) {
                tracing::warn!("hit the delete limit");
                break;
            }
            let r = if unpost {
                let r = resolve(ctx, vp, Perms::WRITE)?;
                let who = uploader(ctx, &r);
                let n = st.up2k.unpost(&r, &who, window)?;
                lim = lim.map(|l| l.saturating_sub(n.files));
                n
            } else {
                let r = resolve(ctx, vp, Perms::DELETE)?;
                st.up2k.delete(&ctx.snap.vfs, &r, &mut lim)?
            };
            total.add(r);
        }
        Ok(total.message())
    })
    .await?;
    Ok(text(StatusCode::OK, msg))
}

/// `POST ?move=<dst>` / `?copy=<dst>`: the full target vpath (from the root).
pub async fn move_or_copy(st: &AppState, ctx: &Arc<Ctx>, copy: bool) -> Result<Response, ApiError> {
    let dst = ctx
        .query
        .get(if copy { "copy" } else { "move" })
        .unwrap_or("");
    if dst.trim_start_matches('/').is_empty() {
        return Err(ApiError::BadRequest("need dst vpath"));
    }
    let dvp = vpath_arg(dst)?;
    blocking(st, ctx, move |st, ctx| {
        let src_need = if copy {
            Perms::READ
        } else {
            Perms::READ | Perms::MOVE
        };
        let src = resolve(ctx, &ctx.vpath, src_need)?;
        if !ctx.in_share_scope(&dvp) {
            return Err(ApiError::Forbidden);
        }
        let dst = resolve(ctx, &dvp, Perms::WRITE)?;
        if copy {
            st.up2k.cp(
                &ctx.snap.vfs,
                &ctx.id,
                &ctx.vpath,
                &src,
                &dst,
                Existing::Refuse,
            )?;
        } else {
            st.up2k.mv(&ctx.snap.vfs, &src, &dst, Existing::Refuse)?;
        }
        Ok(())
    })
    .await?;
    Ok(text(StatusCode::CREATED, "k"))
}

/// upstream's `str_anchor` filter: `^x` prefix, `x$` suffix, `^x$` exact (upstream matches
/// nothing for that one), else a substring; case-insensitive.
struct Filter {
    kind: u8,
    s: String,
}

impl Filter {
    fn new(raw: &str) -> Filter {
        let t = raw.to_lowercase();
        let (a, b) = (
            t.starts_with('^'),
            t.ends_with('$') && t.len() > usize::from(t.starts_with('^')),
        );
        let s = t[usize::from(a)..t.len() - usize::from(b)].to_owned();
        let kind = match (raw.is_empty(), a, b) {
            (true, ..) => 0,
            (_, false, false) => 1,
            (_, true, false) => 2,
            (_, false, true) => 3,
            (_, true, true) => 4,
        };
        Filter { kind, s }
    }

    fn hit(&self, vp: &str) -> bool {
        let v = vp.to_lowercase();
        match self.kind {
            0 => true,
            1 => v.contains(&self.s),
            2 => v.starts_with(&self.s),
            3 => v.ends_with(&self.s),
            _ => v == self.s,
        }
    }
}

/// `/` + the non-empty parts joined.
fn abs_vp(parts: &[&str]) -> String {
    let mut s = String::new();
    for p in parts.iter().filter(|p| !p.is_empty()) {
        s.push('/');
        s.push_str(p);
    }
    if s.is_empty() { "/".into() } else { s }
}

/// `GET ?ups[&filter=]`: the caller's own uploads that unpost could still remove, and their
/// unfinished ones. `{f: [unfinished {at,vp,pd,sz}…, finished {vp,sz,at}…], nu, nc[, noc][, oc]}`.
pub async fn ups(st: &AppState, ctx: &Arc<Ctx>) -> Result<Response, ApiError> {
    let filter = Filter::new(ctx.query.get("filter").unwrap_or(""));
    let body = blocking(st, ctx, move |st, ctx| {
        // `None`: the IP is shared by every client behind an untrusted proxy. Then, as upstream,
        // only a signed-in account's unfinished uploads are listed, and no finished ones.
        let ip = ctx.ip_for_matching();
        let user = ctx.id.user.as_ref().map(|u| u.as_str().to_owned());
        let window: Duration = ctx.snap.config.global.unpost;
        let places = index_scopes(ctx, Perms::WRITE);

        let mut unfinished = Vec::new();
        for u in st.up2k.unfinished() {
            let mine = match &ip {
                Some(ip) => u.up_ip == *ip && u.up_by == user,
                None => user.is_some() && u.up_by == user,
            };
            if !mine {
                continue;
            }
            let Some(vp) = places
                .iter()
                .filter(|p| p.vol.root == u.root)
                .find_map(|p| p.vpath_of(&fp_vfs::join_rel(&u.dir, &u.name)))
            else {
                continue;
            };
            let vp = abs_vp(&[&vp]);
            unfinished
                .push(json!({"at": u.t0, "vp": quotep(&vp), "pd": u.percent(), "sz": u.size}));
        }

        let since = fp_up2k::now() - window.as_secs() as i64;
        // Finished uploads are matched by IP *and* account; never without the IP (`recent_uploads`
        // treats `None` as "any IP").
        let finished: Option<(&str, &[Resolved])> = match &ip {
            Some(ip) if !window.is_zero() => Some((ip.as_str(), &places)),
            _ => None,
        };
        let mut done = Vec::new();
        for (ip, place) in finished
            .iter()
            .flat_map(|(ip, places)| places.iter().map(move |p| (*ip, p)))
        {
            let rows = st.up2k.recent_uploads(
                &place.vol,
                since,
                Some(ip),
                Some(user.as_deref()),
                UPS_MAX,
            )?;
            for r in rows {
                let Some(vp) = place.vpath_of(&fp_vfs::join_rel(&r.dir, &r.name)) else {
                    continue;
                };
                let vp = abs_vp(&[&vp]);
                if filter.hit(&vp) {
                    done.push((r.at, vp, r.size));
                }
            }
        }
        done.sort_by_key(|d| std::cmp::Reverse(d.0));
        let full = done.len() >= UPS_MAX;
        done.truncate(UPS_MAX);
        let (nu, nc) = (unfinished.len(), done.len());
        let mut f = unfinished;
        f.extend(
            done.into_iter()
                .map(|(at, vp, sz)| json!({"vp": quotep(&vp), "sz": sz, "at": at})),
        );
        let mut out = json!({"f": f, "nu": nu, "nc": nc});
        if finished.is_none() {
            out["noc"] = json!(1);
        }
        if full {
            out["oc"] = json!(1);
        }
        Ok(out)
    })
    .await?;
    Ok(Json(body).into_response())
}

/// `GET ?ru[&filter=]`: recent uploads in every indexed volume the caller can read. Who and
/// when are shown to admins of the volume; others see `(You)`/`(?)`, and no time unless
/// `ups-when` is set. Always JSON (the stock UI's HTML page comes with phase 8).
pub async fn recent(st: &AppState, ctx: &Arc<Ctx>) -> Result<Response, ApiError> {
    let raw_filter = ctx.query.get("filter").unwrap_or("").to_owned();
    let filter = Filter::new(&raw_filter);
    let body = blocking(st, ctx, move |st, ctx| {
        let ip = ctx.client_ip.to_string();
        let me = ctx.acct().to_owned();
        let times_public = ctx.snap.config.global.upload_times_public;
        let mut ups: Vec<(i64, Value)> = Vec::new();
        for place in index_scopes(ctx, Perms::READ) {
            let adm = place.perms.contains(Perms::ADMIN);
            let dots = place.perms.contains(Perms::DOT);
            for r in st.up2k.recent_uploads(&place.vol, 0, None, None, RU_MAX)? {
                let Some(vp) = place.vpath_of(&fp_vfs::join_rel(&r.dir, &r.name)) else {
                    continue;
                };
                let vp = abs_vp(&[&vp]);
                if !filter.hit(&vp) || (!dots && vp.contains("/.")) {
                    continue;
                }
                let un = r.by.clone().unwrap_or_else(|| "*".into());
                let (ip_out, un_out, at_out) = if adm {
                    (r.ip.clone(), un, r.at)
                } else {
                    let ipo = if r.ip == ip { "(You)" } else { "(?)" };
                    let uno = if un == "*" || un == me { un } else { "(?)".into() };
                    (ipo.into(), uno, if times_public { r.at } else { 0 })
                };
                ups.push((
                    r.at,
                    json!({"vp": quotep(&vp), "sz": r.size, "ip": ip_out, "at": at_out, "un": un_out}),
                ));
            }
        }
        ups.sort_by_key(|u| std::cmp::Reverse(u.0));
        ups.truncate(RU_MAX);
        let ups: Vec<Value> = ups.into_iter().map(|(_, v)| v).collect();
        Ok(json!({"now": fp_up2k::now(), "filter": raw_filter, "ups": ups}))
    })
    .await?;
    Ok(Json(body).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_anchor_like_upstream() {
        let f = Filter::new("^/A/");
        assert!(f.hit("/a/b") && !f.hit("/b/a/"));
        let f = Filter::new(".TXT$");
        assert!(f.hit("/x.txt") && !f.hit("/x.txt.gz"));
        let f = Filter::new("mid");
        assert!(f.hit("/amidst"));
        let f = Filter::new("^/x$");
        assert!(f.hit("/x") && !f.hit("/xy"));
        assert!(Filter::new("").hit("/anything"));
        assert!(Filter::new("$").hit("/a"), "a lone $ is an empty suffix");
        assert_eq!(abs_vp(&["", "d", "f"]), "/d/f");
        assert_eq!(abs_vp(&["v", "", "f"]), "/v/f");
    }
}
