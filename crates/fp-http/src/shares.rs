//! Share management: create (`POST ?share`), list (`GET ?shares`), edit (`POST ?eshare=`).
//!
//! Wire-compatible with upstream's requests and its `created share: <url>` reply, with:
//! - move/delete grantable (`perms: ["move", "delete"]`; upstream hardcodes both off since 1.20,
//!   which a downstream patch reverted), always bounded by the creator's own permissions;
//! - a random key when none is given (upstream relies on the client for that);
//! - `?shares` as JSON, so clients stop scraping its HTML (the stock page comes with phase 8);
//! - `?eshare` answers JSON instead of an HTML page, extending a share that never expires keeps
//!   it that way (upstream turned it into "expires in N minutes"), and every `shr-adm` user
//!   counts (upstream only matched a single one).
//!
//! Using a share is ordinary resolution in the VFS (see `fp_vfs::share`).

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fp_config::global::ShareWho;
use fp_vfs::{GRANTABLE, Perms, Share, ShareKey, VPath};
use serde::Deserialize;
use serde_json::json;

use crate::AppState;
use crate::ctx::Ctx;
use crate::error::ApiError;
use crate::listing::quotep;

/// Upstream's request: `{k, vp: [..], perms: [..], pw, exp}`.
#[derive(Deserialize)]
struct CreateReq {
    #[serde(default)]
    k: String,
    vp: Vec<String>,
    perms: Vec<String>,
    #[serde(default)]
    pw: String,
    /// Minutes; upstream sends a string ("" or "0" = never).
    #[serde(default)]
    exp: serde_json::Value,
}

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError::Rejected(StatusCode::BAD_REQUEST, msg.into())
}

fn minutes(v: &serde_json::Value) -> Result<Option<f64>, ApiError> {
    let m = match v {
        serde_json::Value::Null => return Ok(None),
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) if s.trim().is_empty() => return Ok(None),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|m: &f64| m.is_finite())
    .ok_or_else(|| bad("exp: minutes expected"))?;
    Ok((m != 0.0).then_some(m))
}

/// `t` moved by `m` minutes, saturating (a huge `exp` must not wrap into the past or panic).
fn plus_minutes(t: i64, m: f64) -> i64 {
    t.saturating_add((m * 60.0) as i64) // the float→int cast saturates too
}

fn now() -> i64 {
    fp_up2k::now()
}

/// `shr-exp-max`: an expiry (`None` = never) no later than the longest lifetime from now.
fn capped(expires: Option<i64>, rules: &fp_config::global::ShareRules) -> Option<i64> {
    let Some(max) = rules.max_lifetime else {
        return expires;
    };
    let latest = plus_minutes(now(), max.as_secs_f64() / 60.0);
    Some(expires.map_or(latest, |e| e.min(latest)))
}

/// The share prefix, or "shares are off".
fn prefix(ctx: &Ctx) -> Result<&VPath, ApiError> {
    ctx.snap
        .vfs
        .share_prefix()
        .ok_or_else(|| bad("shares are disabled in the server config (shr)"))
}

fn signed_in_user(ctx: &Ctx) -> Result<fp_vfs::UserName, ApiError> {
    ctx.id.user.clone().ok_or(ApiError::Unauthorized)
}

fn is_share_admin(ctx: &Ctx) -> bool {
    ctx.id
        .user
        .as_ref()
        .is_some_and(|u| ctx.snap.config.global.share_admins.contains(u))
}

/// The share's link: `shr-site` (upstream: minus its last character, a `/`) or this server.
fn share_url(ctx: &Ctx, s: &Share) -> String {
    let pfx = ctx.snap.vfs.share_prefix().map_or("", |p| p.as_str());
    let tail = match s.files.as_ref().filter(|f| f.len() == 1) {
        Some(f) => f.iter().next().map_or("", String::as_str),
        None => "",
    };
    // unquoted here: quoted exactly once below (abs_url quotes its argument)
    let path = format!("{pfx}/{}/{tail}", s.key.as_str());
    match &ctx.snap.config.global.share_site {
        Some(site) => format!(
            "{}/{}",
            site.strip_suffix('/').unwrap_or(site),
            quotep(&path)
        ),
        None => crate::write::abs_url(ctx, &path),
    }
}

/// `POST /?share` with the JSON body.
pub async fn create(st: &AppState, ctx: &Arc<Ctx>, body: &[u8]) -> Result<Response, ApiError> {
    let owner = signed_in_user(ctx)?;
    prefix(ctx)?;
    let req: CreateReq = serde_json::from_slice(body)
        .map_err(|e| ApiError::Invalid(format!("share request: {e}")))?;

    // what is shared: one folder (`/dir/`), or files of one folder
    let (src, files) = match req.vp.as_slice() {
        [] => return Err(bad("nothing selected to share")),
        [one] if one.ends_with('/') => (one.trim_matches('/').to_owned(), None),
        many => {
            if many.iter().any(|v| v.ends_with('/')) {
                return Err(bad(
                    "you cannot select more than one folder, or mix files and folders in one selection",
                ));
            }
            let mut parent = None;
            let mut names = BTreeSet::new();
            for v in many {
                let v = v.trim_start_matches('/');
                let (p, n) = v.rsplit_once('/').unwrap_or(("", v));
                if parent.get_or_insert(p) != &p {
                    return Err(bad("mismatching base paths in selection"));
                }
                names.insert(n.to_owned());
            }
            (parent.unwrap_or("").to_owned(), Some(names))
        }
    };
    let src = VPath::parse(&src).map_err(|_| bad("bad path"))?;
    if ctx.snap.vfs.share_part(&src).is_some() {
        return Err(bad("you cannot share a share"));
    }

    let mut perms = Perms::empty();
    for p in &req.perms {
        perms |= match p.as_str() {
            "read" => Perms::READ | Perms::GET,
            "write" => Perms::WRITE,
            "move" => Perms::MOVE,
            "delete" => Perms::DELETE,
            "get" => Perms::GET,
            "dot" => Perms::DOT,
            _ => return Err(bad(format!("unknown permission {p:?}"))),
        };
    }
    let perms = perms & GRANTABLE;
    if perms.is_empty() {
        return Err(bad("select at least one permission"));
    }
    let rules = &ctx.snap.config.global.share_rules;
    // a key the client picked must be hard to guess (`shr-kmin`); empty = a random one
    let key = if req.k.is_empty() {
        None
    } else {
        Some(
            ShareKey::chosen(&req.k, rules.key_min_len)
                .map_err(|e| bad(format!("sharekey {:?} is not allowed: {e}", req.k)))?,
        )
    };
    let expires = capped(minutes(&req.exp)?.map(|m| plus_minutes(now(), m)), rules);
    if expires.is_some_and(|t| t <= now()) {
        return Err(bad("exp: the share would be expired already"));
    }

    let (st2, ctx2) = (st.clone(), ctx.clone());
    let share = tokio::task::spawn_blocking(move || -> Result<Share, ApiError> {
        let (st, ctx) = (&st2, &ctx2);
        let vfs = &ctx.snap.vfs;
        // the creator holds everything granted, on the source as it is now
        let r = vfs
            .resolve(&src, &ctx.id, perms)
            .map_err(|_| bad("you dont have all the perms you tried to grant"))?;
        let allowed = match ctx.snap.config.global.share_who {
            ShareWho::Nobody => false,
            ShareWho::Admins => r.perms.contains(Perms::ADMIN),
            ShareWho::Auth => true,
        };
        if !allowed {
            return Err(bad("you dont have perms to create shares from this volume"));
        }
        let md = r
            .metadata()
            .map_err(|_| bad("selected folder not found on disk"))?;
        if !md.is_dir() {
            return Err(bad("selected folder not found on disk"));
        }
        for f in files.iter().flatten() {
            let ok = src
                .join(f)
                .ok()
                .and_then(|vp| vfs.resolve(&vp, &ctx.id, Perms::empty()).ok())
                .and_then(|r| r.metadata().ok())
                .is_some_and(|m| m.is_file());
            if !ok {
                return Err(bad(format!("selected file not found on disk: {f:?}")));
            }
        }
        let pw = if req.pw.is_empty() {
            None
        } else {
            Some(fp_auth::password::hash_password(&req.pw).map_err(ApiError::Internal)?)
        };
        // IdP groups only: config groups are looked up fresh at every use
        let cfg_groups = &ctx.snap.config.groups;
        let owner_groups = ctx
            .id
            .groups
            .iter()
            .filter(|g| !cfg_groups.get(*g).is_some_and(|m| m.contains(&owner)))
            .cloned()
            .collect();
        let mut share = Share {
            key: key.clone().unwrap_or_else(ShareKey::random),
            src,
            files,
            perms,
            pw,
            owner,
            owner_groups,
            created: now(),
            expires,
        };
        // a random key that happens to be taken is drawn again; a chosen one is refused
        for _ in 0..8 {
            if store(st, &share)? {
                return Ok(share);
            }
            if key.is_some() {
                return Err(bad(format!(
                    "sharekey {:?} is already in use",
                    share.key.as_str()
                )));
            }
            share.key = ShareKey::random();
        }
        Err(ApiError::Internal("no free share key".into()))
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))??;

    tracing::info!(
        key = share.key.as_str(),
        src = %share.src,
        perms = share.perms.letters(),
        owner = %share.owner,
        "share created"
    );
    let url = share_url(ctx, &share);
    if ctx.api {
        return Ok((
            StatusCode::CREATED,
            Json(json!({"url": url, "k": share.key.as_str()})),
        )
            .into_response());
    }
    Ok((
        StatusCode::CREATED,
        [("content-type", "text/plain; charset=utf-8")],
        format!("created share: {url}\r\n"),
    )
        .into_response())
}

/// The database first (so a share never exists only in memory), then the live table.
fn store(st: &AppState, share: &Share) -> Result<bool, ApiError> {
    if st.shares.get(share.key.as_str()).is_some() {
        return Ok(false);
    }
    if let Some(db) = &st.share_db
        && !db
            .insert(share)
            .map_err(|e| ApiError::Internal(e.to_string()))?
    {
        return Ok(false);
    }
    Ok(st.shares.insert(share.clone()))
}

fn may_edit(ctx: &Ctx, s: &Share) -> bool {
    ctx.id.user.as_ref() == Some(&s.owner) || is_share_admin(ctx)
}

/// The shares this caller may see and manage (all of them for `shr-adm` users); the JSON list
/// and the stock UI's page both use it.
pub(crate) fn visible(st: &AppState, ctx: &Ctx) -> Result<Vec<Arc<Share>>, ApiError> {
    signed_in_user(ctx)?;
    prefix(ctx)?;
    Ok(st
        .shares
        .all()
        .into_iter()
        .filter(|s| may_edit(ctx, s))
        .collect())
}

/// `GET ?shares`: the caller's shares, as JSON.
pub async fn list(st: &AppState, ctx: &Arc<Ctx>) -> Result<Response, ApiError> {
    let t = now();
    let shares: Vec<_> = visible(st, ctx)?
        .into_iter()
        .map(|s| {
            json!({
                "k": s.key.as_str(),
                "url": share_url(ctx, &s),
                "src": format!("/{}", s.src.as_str()),
                "files": s.files,
                "perms": s.perms.letters(),
                "pw": s.pw.is_some(),
                "owner": s.owner.as_str(),
                "created": s.created,
                "expires": s.expires,
                "expired": s.expired(t),
            })
        })
        .collect();
    Ok(Json(json!({"now": t, "shares": shares})).into_response())
}

/// `POST ?eshare=<rm|minutes>&skey=<key>`: delete, or add minutes to the expiry (an expired
/// share is revived from now; negative minutes shorten it; a share that never expires stays so).
pub async fn edit(st: &AppState, ctx: &Arc<Ctx>) -> Result<Response, ApiError> {
    signed_in_user(ctx)?;
    prefix(ctx)?;
    let act = ctx.query.get("eshare").unwrap_or("").to_owned();
    let skey = ctx
        .query
        .get("skey")
        .map(str::to_owned)
        .unwrap_or_else(|| ctx.vpath.name().to_owned());
    let share = st
        .shares
        .get(&skey)
        .filter(|s| may_edit(ctx, s))
        .ok_or_else(|| bad("that sharekey didn't match anything"))?;

    let (st2, ctx2) = (st.clone(), ctx.clone());
    let out = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, ApiError> {
        let db_err = |e: fp_db::shares::ShareDbError| ApiError::Internal(e.to_string());
        if act == "rm" {
            if let Some(db) = &st2.share_db {
                db.delete(&share.key).map_err(db_err)?;
            }
            st2.shares.remove(&share.key);
            tracing::info!(key = share.key.as_str(), by = ctx2.acct(), "share deleted");
            return Ok(json!({"k": share.key.as_str(), "deleted": true}));
        }
        let m = minutes(&serde_json::Value::String(act))?
            .ok_or_else(|| bad("eshare: rm or a number of minutes"))?;
        let t = now();
        let expires = capped(
            share.expires.map(|e| plus_minutes(e.max(t), m).max(t)),
            &ctx2.snap.config.global.share_rules,
        );
        if let Some(db) = &st2.share_db {
            // if the row is gone (deleted between our fetch and now), don't resurrect it in memory
            if !db.set_expires(&share.key, expires).map_err(db_err)? {
                st2.shares.remove(&share.key);
                return Err(bad("that share no longer exists"));
            }
        }
        let mut s = (*share).clone();
        s.expires = expires;
        st2.shares.put(s);
        Ok(json!({"k": share.key.as_str(), "expires": expires}))
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))??;
    Ok(Json(out).into_response())
}

/// Housekeeping: shares expired longer than `shr-rt` ago are deleted.
pub fn prune(st: &AppState, revive: std::time::Duration) {
    let before = now() - revive.as_secs() as i64;
    let gone = match &st.share_db {
        Some(db) => match db.prune(before) {
            Ok(k) => k,
            Err(e) => {
                tracing::error!("shares: prune failed: {e}");
                return;
            }
        },
        None => st
            .shares
            .all()
            .iter()
            .filter(|s| s.expires.is_some_and(|e| e < before))
            .map(|s| s.key.clone())
            .collect(),
    };
    for k in gone {
        st.shares.remove(&k);
        tracing::info!(key = k.as_str(), "expired share deleted");
    }
}

#[cfg(test)]
mod tests {
    use super::plus_minutes;

    #[test]
    fn expiry_math_saturates() {
        assert_eq!(plus_minutes(100, 2.0), 220);
        assert_eq!(plus_minutes(100, -1.0), 40);
        assert_eq!(
            plus_minutes(1_700_000_000, 1e300),
            i64::MAX,
            "no wrap into the past"
        );
        assert_eq!(
            plus_minutes(1_700_000_000, -1e300),
            i64::MIN + 1_700_000_000
        );
    }
}
