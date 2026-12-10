//! Requests under the share prefix (`/<shr>/…`): what a share visitor may do, and how every
//! answer there is hardened. docs/REFACTOR-shares-path.md has the why; docs/SECURITY.md §51–55
//! the threat model.
//!
//! - **Everything a visitor's browser needs is under the prefix**: the app's assets at
//!   `/<shr>/.cpr/ui/…` ([`asset`]; `.cpr` can never be a share key, keys have no dots), every
//!   API call on the share's own path. So nginx exposes `/<shr>/` alone and nothing else.
//! - **Management is refused there** ([`admit`]): the control panel, share management, admin
//!   actions, upload/download lists, office editing, the log message and the account forms of
//!   the multipart POST. They answer 403 `not available through a share link`, so nginx needs
//!   no rule to send them through the login (the `/uri_with_query` trick).
//! - **Every answer gets strict headers** ([`harden`]).

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header, request::Parts};
use axum::response::Response;

use crate::Snapshot;
use crate::ctx::{Ctx, Query};
use crate::error::ApiError;

/// Query keys the server acts on that are a visitor's business: browsing (`ls`, `tree`,
/// `dots`, `b`), reading (`dl`, `txt`, `th` and its `sub`, `zls`, `zget`, `tail`, `zip`, `tar`), the app's
/// editor view (`edit`), search, and what the share's own permissions allow (uploads with
/// `want`/`replace`/`life`, `move`, `copy`, `delete` and `unpost` of one's own upload).
// only read by the classification test: the server needs no list of what it allows
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const VISITOR_KEYS: &[&str] = &[
    "ls", "tree", "dots", "b", "j", "pw", "dl", "txt", "th", "sub", "zls", "zget", "tail", "zip",
    "tar", "edit", "edit2", "srch", "want", "replace", "life", "move", "copy", "delete", "unpost",
    "lim", "filter", "name",
];

/// Query keys the server acts on that belong to signed-in users at `/` (behind the login):
/// refused under the prefix. A test (`every_query_key_is_classified`) fails when a handler reads
/// a key that is in neither list, so a new feature cannot slip into shares unnoticed.
pub(crate) const MANAGEMENT_KEYS: &[&str] = &[
    "h",
    "hc",
    "shares",
    "share",
    "eshare",
    "skey",
    "setck",
    "cc",
    "reset",
    "scan",
    "dedupe",
    "stack",
    "idp",
    "reload",
    "dls",
    "ups",
    "ru",
    "smsg",
    "wopi",
    "access_token",
    "all",
];

/// Multipart `act`s that are account business (the login form, logout, password change).
pub(crate) const MANAGEMENT_ACTS: &[&str] = &["login", "logout", "chpw"];

/// May a share visitor send this? Unknown keys mean nothing to the server and pass; methods
/// are WebDAV and uploads, checked against the share's permissions like any other request.
pub(crate) fn admit(q: &Query) -> Result<(), ApiError> {
    match MANAGEMENT_KEYS.iter().find(|k| q.has(k)) {
        Some(k) => {
            tracing::info!(
                key = k,
                "refused under the share prefix: management request"
            );
            Err(ApiError::NotInShare)
        }
        None => Ok(()),
    }
}

/// `GET|HEAD /<shr>/.cpr/ui/<file>`: the app's assets for share pages, answered before any
/// authentication (they are the same public files as `/.cpr/ui/`). `None`: not such a path.
pub(crate) fn asset(snap: &Snapshot, parts: &Parts) -> Option<Response> {
    let prefix = snap.vfs.share_prefix()?;
    let base = crate::spa::share_base(prefix);
    let rest = parts.uri.path().strip_prefix(&base)?.strip_prefix('/')?;
    let mut r = match parts.method {
        Method::GET | Method::HEAD => {
            crate::spa::asset(rest, &parts.headers, parts.method == Method::HEAD)
        }
        _ => axum::response::IntoResponse::into_response(StatusCode::METHOD_NOT_ALLOWED),
    };
    harden(r.headers_mut(), false);
    Some(r)
}

/// Is the raw request path under the share prefix? (For answers made before a [`Ctx`] exists.)
pub(crate) fn under_prefix(snap: &Snapshot, path: &str) -> bool {
    snap.vfs.share_prefix().is_some_and(|p| {
        let p = format!("/{}", crate::listing::quotep(p.as_str()));
        path.strip_prefix(&p)
            .is_some_and(|r| r.is_empty() || r.starts_with('/'))
    })
}

/// Headers on every answer under the prefix: no `Referer` leaves a share page (the URL is the
/// secret), no search engine indexes it, no type sniffing, and anything that is not the app's
/// own page (a shared file, an error, `?b`) runs as a sandboxed document: no script, no same
/// origin, so even an HTML or SVG file opened directly cannot act as the share. PDFs are left
/// out of the sandbox: browsers refuse to show a PDF in a sandboxed document.
pub(crate) fn harden(h: &mut HeaderMap, sandbox: bool) {
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let pdf = h
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"application/pdf"));
    if sandbox && !pdf && !h.contains_key(header::CONTENT_SECURITY_POLICY) {
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("sandbox"),
        );
    }
}

/// A browser opening a share path that failed for a reason the app can explain (the password
/// prompt, "this share link is not valid", a file that is gone): it gets the app, which asks
/// again through the API and shows the answer, instead of a bare error text.
pub(crate) fn wants_app_instead(ctx: &Ctx, method: &Method, resp: &Response) -> bool {
    matches!(
        resp.status(),
        StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND
    ) && *method == Method::GET
        && !ctx.api
        && !ctx.query.has("dl")
        && crate::pages::is_navigation(ctx)
        && crate::spa::available()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `query.has("…")` / `q.get("…")` literal in the handlers is either a visitor key or
    /// a management key: adding a feature means deciding whether share visitors get it.
    #[test]
    fn every_query_key_is_classified() {
        let src = [
            include_str!("dispatch.rs"),
            include_str!("archive.rs"),
            include_str!("fsops.rs"),
            include_str!("write.rs"),
            include_str!("upload.rs"),
            include_str!("listing.rs"),
            include_str!("search.rs"),
            include_str!("shares.rs"),
            include_str!("thumb.rs"),
            include_str!("tail.rs"),
            include_str!("pages.rs"),
            include_str!("admin.rs"),
            include_str!("file.rs"),
            include_str!("cache304.rs"),
            include_str!("wopi.rs"),
            include_str!("tokens.rs"),
            include_str!("dav.rs"),
            include_str!("downloads.rs"),
        ]
        .concat();
        let re =
            regex::Regex::new(r#"\b(?:q|query)\s*\.\s*(?:has|get)\("([a-z0-9_-]+)"\)"#).unwrap();
        let mut seen = std::collections::BTreeSet::new();
        for c in re.captures_iter(&src) {
            seen.insert(c[1].to_owned());
        }
        assert!(
            seen.len() > 20,
            "the pattern finds the handlers' keys: {seen:?}"
        );
        let unclassified: Vec<_> = seen
            .iter()
            .filter(|k| {
                !VISITOR_KEYS.contains(&k.as_str()) && !MANAGEMENT_KEYS.contains(&k.as_str())
            })
            .collect();
        assert!(
            unclassified.is_empty(),
            "classify these query keys in share_visit.rs (VISITOR_KEYS or MANAGEMENT_KEYS): {unclassified:?}"
        );
        for k in VISITOR_KEYS {
            assert!(!MANAGEMENT_KEYS.contains(k), "{k} in both lists");
        }
    }
}
