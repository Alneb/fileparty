//! Typed API errors (ARCHITECTURE invariant 4): one enum, one place that turns it into a status
//! and body. JSON for API calls, plain text otherwise; never a redirect.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use fp_vfs::VfsError;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("bad request: {0}")]
    BadRequest(&'static str),
    /// A 400 whose reason depends on the input (search syntax errors).
    #[error("bad request: {0}")]
    Invalid(String),
    /// A refusal whose status and text come from the operation (upload protocol messages that
    /// clients match on, verbatim).
    #[error("{1}")]
    Rejected(StatusCode, String),
    /// 422 "try again later" (an upload in progress elsewhere, a busy source): a normal client
    /// situation, so never a ban strike (upstream exempts the same replies).
    #[error("{0}")]
    RetryLater(String),
    #[error("content-length required")]
    LengthRequired,
    #[error("request body too large")]
    TooLarge,
    #[error("busy; retry in a moment")]
    Busy,
    #[error("{0}")]
    Unavailable(String),
    /// Not signed in (or a wrong password) where signing in would help.
    #[error("sign in required")]
    Unauthorized,
    #[error("wrong password")]
    WrongPassword,
    #[error("banned for {0}s (too many wrong passwords)")]
    Banned(u64),
    /// 429 with `Retry-After` (seconds): too many wrong share passwords (`shr-pw-ip`/`-key`).
    #[error("too many wrong passwords for this share; try again in {0} s")]
    ShareThrottled(u64),
    /// Under the share prefix: a request that is not browsing, downloading or an upload the
    /// share allows (share_visit.rs). Management lives at `/` only.
    #[error("not available through a share link")]
    NotInShare,
    #[error("forbidden")]
    Forbidden,
    #[error("not found")]
    NotFound,
    /// A share link with no usable share behind it (see `VfsError::ShareGone`).
    #[error("this share link is not valid: it expired or was removed")]
    ShareGone,
    #[error("method not allowed")]
    MethodNotAllowed,
    /// WebDAV: a lock held by someone else covers the target (its root href).
    #[error("locked")]
    Locked(String),
    /// WebDAV: `PROPFIND` with `Depth: infinity` on a folder (refused, as upstream by default).
    #[error("Depth: infinity is not supported")]
    FiniteDepth,
    #[error("range not satisfiable")]
    RangeNotSatisfiable { size: u64 },
    /// The client went away mid-request (cancelled upload): not a server fault.
    #[error("client disconnected")]
    ClientGone,
    #[error("internal error")]
    Internal(String),
}

impl ApiError {
    pub fn status(&self) -> StatusCode {
        match self {
            ApiError::BadRequest(_) | ApiError::Invalid(_) => StatusCode::BAD_REQUEST,
            ApiError::Rejected(s, _) => *s,
            ApiError::RetryLater(_) => StatusCode::UNPROCESSABLE_ENTITY,
            ApiError::LengthRequired => StatusCode::LENGTH_REQUIRED,
            ApiError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            ApiError::Busy => StatusCode::TOO_MANY_REQUESTS,
            ApiError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            ApiError::Unauthorized | ApiError::WrongPassword => StatusCode::UNAUTHORIZED,
            ApiError::Banned(_) | ApiError::Forbidden | ApiError::NotInShare => {
                StatusCode::FORBIDDEN
            }
            ApiError::ShareThrottled(_) => StatusCode::TOO_MANY_REQUESTS,
            ApiError::NotFound | ApiError::ShareGone => StatusCode::NOT_FOUND,
            ApiError::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            ApiError::Locked(_) => StatusCode::LOCKED,
            ApiError::FiniteDepth => StatusCode::FORBIDDEN,
            ApiError::RangeNotSatisfiable { .. } => StatusCode::RANGE_NOT_SATISFIABLE,
            ApiError::ClientGone => StatusCode::BAD_REQUEST,
            ApiError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Map a VFS refusal. Anonymous callers get 401 for *every* refusal (signing in may help, and
    /// clients read 401 as "sign in first"); signed-in callers get 404 when the volume or dotfile is
    /// hidden from them and 403 when they can see it but lack the permission. Both answers are
    /// decided before the filesystem is touched, so neither reveals whether a path exists.
    pub fn from_vfs(e: VfsError, signed_in: bool) -> ApiError {
        match (e, signed_in) {
            // signing in cannot revive a dead share link; a locked share asks for its password
            (VfsError::ShareGone, _) => ApiError::ShareGone,
            (VfsError::ShareLocked, _) => ApiError::Unauthorized,
            (_, false) => ApiError::Unauthorized,
            (VfsError::NotFound, true) => ApiError::NotFound,
            (VfsError::Forbidden { .. }, true) => ApiError::Forbidden,
        }
    }

    pub fn from_io(e: std::io::Error) -> ApiError {
        use std::io::ErrorKind as K;
        match e.kind() {
            K::NotFound | K::NotADirectory => ApiError::NotFound,
            // cap-std reports a containment refusal as PermissionDenied: same answer as missing.
            K::PermissionDenied => ApiError::NotFound,
            K::ConnectionAborted | K::ConnectionReset | K::BrokenPipe => {
                tracing::info!("client disconnected: {e}");
                ApiError::ClientGone
            }
            _ => ApiError::Internal(e.to_string()),
        }
    }

    pub fn into_response_for(self, json: bool) -> Response {
        if let ApiError::Internal(msg) = &self {
            tracing::error!("internal error: {msg}");
        }
        let status = self.status();
        // WebDAV conditions have a defined XML body (RFC 4918 16)
        let dav_body = match &self {
            ApiError::Locked(href) => Some(fp_dav::ms::lock_token_submitted(href)),
            ApiError::FiniteDepth => Some(fp_dav::ms::finite_depth()),
            _ => None,
        };
        if let Some(b) = dav_body {
            return (
                status,
                [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
                b,
            )
                .into_response();
        }
        let text = self.to_string(); // never includes internal details
        let mut resp = if json {
            let mut j = serde_json::json!({ "error": text, "status": status.as_u16() });
            // the same fields as the sign-in form's refusal (`pages::login_reply`): a banned
            // client is refused before any handler runs, the form included
            if let ApiError::Banned(secs) = &self {
                j["reason"] = "banned".into();
                j["retryAfter"] = (*secs).max(1).into();
                j["msg"] = format!(
                    "too many wrong passwords; try again in {}",
                    fp_log::human::duration(std::time::Duration::from_secs((*secs).max(1)))
                )
                .into();
            }
            (status, axum::Json(j)).into_response()
        } else {
            (status, format!("{text}\n")).into_response()
        };
        if matches!(self, ApiError::RetryLater(_)) {
            resp.extensions_mut().insert(crate::strikes::NoStrike);
        }
        // a ban says when it ends (clients and the app's sign-in form show the wait)
        if let ApiError::Banned(secs) = self
            && let Ok(v) = HeaderValue::from_str(&secs.max(1).to_string())
        {
            resp.headers_mut().insert(header::RETRY_AFTER, v);
        }
        if let ApiError::RangeNotSatisfiable { size } = self
            && let Ok(v) = HeaderValue::from_str(&format!("bytes */{size}"))
        {
            resp.headers_mut().insert(header::CONTENT_RANGE, v);
        }
        if let ApiError::ShareThrottled(secs) = self {
            resp.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(secs.max(1)));
        }
        resp
    }
}

/// A refused sign-in (logged here, once, for every caller: request auth and the login form).
impl From<fp_auth::AuthError> for ApiError {
    fn from(e: fp_auth::AuthError) -> ApiError {
        match e {
            fp_auth::AuthError::WrongPassword { client_ip } => {
                tracing::info!(target: "security", "{client_ip}: wrong password");
                ApiError::WrongPassword
            }
            fp_auth::AuthError::Banned {
                client_ip,
                remaining,
            } => {
                tracing::info!(
                    target: "security",
                    "{client_ip}: refused, banned for another {}",
                    fp_log::human::duration(remaining)
                );
                ApiError::Banned(remaining.as_secs())
            }
            fp_auth::AuthError::ShareThrottled {
                client_ip,
                retry_after,
            } => {
                tracing::info!(
                    target: "security",
                    "{client_ip}: share password not checked, too many wrong ones (retry in {})",
                    fp_log::human::duration(retry_after)
                );
                // whole seconds, rounded up: a client retrying at once must not be early
                ApiError::ShareThrottled(
                    retry_after.as_secs() + u64::from(retry_after.subsec_nanos() > 0),
                )
            }
        }
    }
}
