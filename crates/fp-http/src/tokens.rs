//! API tokens over HTTP (docs/TOKENS.md):
//! - `GET /.cpr/auth`: the gate for nginx `auth_request`. 204 when the request carries a valid
//!   token (headers `X-Cpr-User` / `X-Cpr-Token` say whose / which), else 401. nginx then skips
//!   Authelia; fileparty checks the token again on the real request (never a header alone).
//! - `GET /.cpr/tokens` (own; `?all` for admins: everyone's), `POST /.cpr/tokens` (JSON
//!   `{name, perms, paths?, days?}` → 201 with the token text, shown once),
//!   `DELETE /.cpr/tokens/<id>`. Signed-in users only, and not with a token (a leaked token
//!   cannot mint more). POST/DELETE pass the same cross-site check as every other write.

use std::net::SocketAddr;

use axum::Json;
use axum::body::Body;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use fp_auth::Via;
use fp_auth::tokens::{NewToken, TokenError};
use fp_config::{Perms, VPath};

use crate::ctx::Ctx;
use crate::{ApiError, AppState};

const MAX_BODY: usize = 16 << 10;
const MAX_PATHS: usize = 32;
const MAX_DAYS: u64 = 3650;

async fn ctx_of(
    st: &AppState,
    peer: SocketAddr,
    req: Request<Body>,
) -> Result<(Ctx, axum::http::request::Parts, Body), Box<Response>> {
    let snap = st.snap.load_full();
    let (parts, body) = req.into_parts();
    match Ctx::build(snap, &parts, peer).await {
        Ok(c) => Ok((c, parts, body)),
        Err((e, _)) => Err(Box::new(e.into_response_for(true))),
    }
}

/// The nginx gate.
pub async fn gate(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut req: Request<Body>,
) -> Response {
    // An auth_request subrequest carries no query string: take the original request's
    // (nginx sends X-Original-URI), so `?pw=fpt_…` is checked here as the app will see it.
    // Harmless if forged: it only chooses which credential is checked.
    if let Some(q) = req
        .headers()
        .get("x-original-uri")
        .and_then(|v| v.to_str().ok())
        .and_then(|u| u.split_once('?'))
        .map(|(_, q)| q.to_owned())
        && let Ok(uri) = format!("{}?{q}", req.uri().path()).parse()
    {
        *req.uri_mut() = uri;
    }
    let ctx = match ctx_of(&st, peer, req).await {
        Ok((c, _, _)) => c,
        // a wrong or expired token: 401, as for no token
        Err(_) => return StatusCode::UNAUTHORIZED.into_response(),
    };
    if ctx.via != Via::Token {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut r = StatusCode::NO_CONTENT.into_response();
    if let Some(u) = &ctx.id.user
        && let Ok(v) = HeaderValue::from_str(u.as_str())
    {
        r.headers_mut().insert("x-fp-user", v);
    }
    r
}

/// Who may manage tokens: a signed-in user, not through a token.
fn manager(ctx: &Ctx) -> Result<&fp_config::UserName, ApiError> {
    match (&ctx.id.user, ctx.via) {
        (_, Via::Token) => Err(ApiError::Forbidden),
        (Some(u), _) => Ok(u),
        (None, _) => Err(ApiError::Unauthorized),
    }
}

fn store_err(e: TokenError) -> ApiError {
    match e {
        TokenError::Db(e) => ApiError::Internal(e.to_string()),
        TokenError::NoDatabase => ApiError::Unavailable(e.to_string()),
        other => ApiError::Invalid(other.to_string()),
    }
}

fn csrf(ctx: &Ctx, parts: &axum::http::request::Parts) -> Result<(), ApiError> {
    match crate::cors::check(ctx, &parts.method) {
        crate::cors::Verdict::Foreign(origin) => {
            tracing::warn!(ip = %ctx.client_ip, origin, "cors-reject {} /.cpr/tokens", parts.method);
            Err(ApiError::Rejected(
                StatusCode::FORBIDDEN,
                "rejected by cors-check (see fileserver log)".into(),
            ))
        }
        _ => Ok(()),
    }
}

pub async fn list(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request<Body>,
) -> Response {
    let (ctx, _, _) = match ctx_of(&st, peer, req).await {
        Ok(x) => x,
        Err(r) => return *r,
    };
    let run = async {
        let me = manager(&ctx)?.clone();
        let all = ctx.query.get("all").is_some();
        if all && !ctx.is_admin_somewhere() {
            return Err(ApiError::Forbidden);
        }
        let owner = (!all).then_some(me);
        // the config's [tokens] first (fixed), then the ones made here; no database = only those
        let mut tokens = ctx.snap.auth.declared_tokens(owner.as_ref());
        // the DB read is SQLite: keep it off the runtime thread
        let state = ctx.snap.auth.state().clone();
        let had_declared = !tokens.is_empty();
        let listed = tokio::task::spawn_blocking(move || state.tokens.list(owner.as_ref()))
            .await
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        match listed {
            Ok(made) => tokens.extend(made),
            Err(TokenError::NoDatabase) if had_declared => {}
            Err(e) => return Err(store_err(e)),
        }
        Ok::<_, ApiError>(
            Json(serde_json::json!({ "tokens": tokens, "admin": ctx.is_admin_somewhere() }))
                .into_response(),
        )
    };
    run.await.unwrap_or_else(|e| e.into_response_for(true))
}

#[derive(Deserialize)]
struct Create {
    name: String,
    /// Permission letters, e.g. "r", "rw", "rwmd".
    perms: String,
    #[serde(default)]
    paths: Vec<String>,
    /// Lifetime in days; absent or null = until revoked.
    days: Option<u64>,
}

pub async fn create(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request<Body>,
) -> Response {
    let (ctx, parts, body) = match ctx_of(&st, peer, req).await {
        Ok(x) => x,
        Err(r) => return *r,
    };
    let run = async {
        csrf(&ctx, &parts)?;
        let me = manager(&ctx)?.clone();
        let bytes = axum::body::to_bytes(body, MAX_BODY)
            .await
            .map_err(|_| ApiError::TooLarge)?;
        let c: Create = serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::Invalid(format!("token request: {e}")))?;
        let perms = Perms::parse(c.perms.trim())
            .map_err(|ch| ApiError::Invalid(format!("unknown permission {ch:?}")))?;
        if c.paths.len() > MAX_PATHS {
            return Err(ApiError::BadRequest("too many folders"));
        }
        if c.paths
            .iter()
            .any(|p| p.split('/').any(|seg| seg == ".." || seg == "."))
        {
            return Err(ApiError::BadRequest(
                "a folder path may not contain . or .. segments",
            ));
        }
        let paths = c
            .paths
            .iter()
            .map(|p| {
                VPath::parse(p.trim())
                    .map_err(|_| ApiError::Invalid(format!("not a folder path: {p:?}")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let lifetime = match c.days {
            Some(0) | None => None,
            Some(d) if d <= MAX_DAYS => Some(d * 86_400),
            Some(_) => return Err(ApiError::BadRequest("at most 3650 days")),
        };
        let groups = ctx.id.groups.clone();
        let store_snap = ctx.snap.clone();
        let name = c.name;
        let (info, text) = tokio::task::spawn_blocking(move || {
            store_snap.auth.state().tokens.create(&NewToken {
                owner: &me,
                groups: &groups,
                name: &name,
                perms,
                paths: &paths,
                lifetime,
            })
        })
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map_err(store_err)?;
        tracing::info!(ip = %ctx.client_ip, user = info.owner.as_str(), id = info.id, perms = info.perms, "API token created: {:?}", info.name);
        Ok::<_, ApiError>(
            (
                StatusCode::CREATED,
                Json(serde_json::json!({ "token": text, "info": info })),
            )
                .into_response(),
        )
    };
    run.await.unwrap_or_else(|e| e.into_response_for(true))
}

pub async fn revoke(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request<Body>,
) -> Response {
    let (ctx, parts, _) = match ctx_of(&st, peer, req).await {
        Ok(x) => x,
        Err(r) => return *r,
    };
    let run = async {
        csrf(&ctx, &parts)?;
        let me = manager(&ctx)?.clone();
        // admins may revoke anyone's
        let owner = (!ctx.is_admin_somewhere()).then_some(me.clone());
        let state = ctx.snap.auth.state().clone();
        let id_owned = id.clone();
        // the DB write is SQLite: keep it off the runtime thread
        let revoked =
            tokio::task::spawn_blocking(move || state.tokens.revoke(&id_owned, owner.as_ref()))
                .await
                .map_err(|e| ApiError::Internal(e.to_string()))?
                .map_err(store_err)?;
        if revoked {
            tracing::info!(ip = %ctx.client_ip, user = me.as_str(), id, "API token revoked");
            Ok::<_, ApiError>(StatusCode::NO_CONTENT.into_response())
        } else {
            Err(ApiError::NotFound)
        }
    };
    run.await.unwrap_or_else(|e| e.into_response_for(true))
}
