//! The built-in web UI (`web/`, Svelte): what a browser gets when it opens a folder, unless the
//! config says `ui: stock`. Routed like the stock UI: `/music/` answers with the app, and the app
//! shows `/music/` (it reads its own path). Its files live at `/.cpr/ui/…`, and for share visitors
//! also at `/<shr>/.cpr/ui/…` (the same files: the build is relative, only index.html names a
//! base, filled in per page; docs/REFACTOR-shares-path.md).
//!
//! `web/dist` is embedded at build time (`npm run build` in `web/` first; the Docker build does).
//! A build without it still works: `available()` is false and browsers get the stock UI.

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../web/dist/"]
#[allow_missing = true]
struct Dist;

pub fn available() -> bool {
    Dist::get("index.html").is_some()
}

/// What `index.html` names its assets with (web/vite.config.js writes it; keep in step).
const ASSET_PREFIX: &str = "%FP_UI%";

/// The main app's assets.
pub(crate) const MAIN_BASE: &str = "/.cpr/ui";

/// What the app's page needs, for the share pages' `Content-Security-Policy`
/// (docs/SECURITY.md §53): its own scripts and the pdf viewer's wasm, inline style attributes
/// (Svelte), pictures/media/workers from the server or made in the page (`blob:`, `data:`),
/// fetches to the same origin only, no plugins, no `<base>` rewrites, not framed by anyone.
pub(crate) const SHARE_PAGE_CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; \
style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; \
font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; frame-src 'self'; \
object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Where a share page loads the app from: `/<shr>/.cpr/ui` (`shr` as a URL path).
pub(crate) fn share_base(prefix: &fp_vfs::VPath) -> String {
    format!("/{}/.cpr/ui", crate::listing::quotep(prefix.as_str()))
}

/// The app's page for this request: share visitors get it with the share prefix's asset base
/// and the strict CSP, so the page needs nothing outside the prefix.
pub(crate) fn app(ctx: &crate::Ctx, head: bool) -> Response {
    match (&ctx.realm, ctx.snap.vfs.share_prefix()) {
        (crate::ctx::Realm::Share { .. }, Some(p)) => {
            let mut r = page(&ctx.headers, head, &share_base(p));
            r.headers_mut().insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(SHARE_PAGE_CSP),
            );
            r
        }
        _ => page(&ctx.headers, head, MAIN_BASE),
    }
}

/// The app's page, for any folder: its assets at `base` ([`MAIN_BASE`] or [`share_base`]).
pub(crate) fn page(req: &HeaderMap, head: bool, base: &str) -> Response {
    let Some(f) = Dist::get("index.html") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let html = String::from_utf8_lossy(&f.data).replace(ASSET_PREFIX, base);
    // one ETag per base: a share page and a main page are different documents
    let mut h = <sha2::Sha256 as sha2::Digest>::new();
    sha2::Digest::update(&mut h, f.metadata.sha256_hash());
    sha2::Digest::update(&mut h, base.as_bytes());
    let etag = format!("\"{}\"", hex(&sha2::Digest::finalize(h)[..12]));
    respond("index.html", etag, req, head, html.into_bytes().into())
}

/// `GET <base>/<path>`: the same files under every base.
pub(crate) fn asset(path: &str, req: &HeaderMap, head: bool) -> Response {
    let Some(f) = Dist::get(path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let etag = format!("\"{}\"", hex(&f.metadata.sha256_hash()[..12]));
    // rust-embed's data is `&'static` for an embedded build: hand it to hyper without the
    // per-request copy `into_owned()` made (the PDF wasm alone is ~4.6 MiB).
    let body = match f.data {
        std::borrow::Cow::Borrowed(b) => axum::body::Bytes::from_static(b),
        std::borrow::Cow::Owned(v) => axum::body::Bytes::from(v),
    };
    respond(path, etag, req, head, body)
}

fn respond(
    path: &str,
    etag: String,
    req: &HeaderMap,
    head: bool,
    body: axum::body::Bytes,
) -> Response {
    let ctype = mime_guess::from_path(path)
        .first_raw()
        .unwrap_or("application/octet-stream");
    let ctype = if ctype.starts_with("text/") || ctype.ends_with("javascript") {
        format!("{ctype}; charset=utf-8")
    } else {
        ctype.to_owned()
    };
    let mut h = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&ctype) {
        h.insert(header::CONTENT_TYPE, v);
    }
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    // vite names every asset after its content: cache those forever; the page itself (which
    // names the current assets) is revalidated
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if path.starts_with("assets/") {
            "max-age=31536000, immutable"
        } else {
            "no-cache"
        }),
    );
    if let Ok(v) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, v);
    }
    let fresh = req
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag));
    if fresh {
        return (StatusCode::NOT_MODIFIED, h).into_response();
    }
    if head {
        return (StatusCode::OK, h).into_response();
    }
    (StatusCode::OK, h, body).into_response()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_the_build_when_present() {
        if !available() {
            eprintln!("web/dist not built: skipping");
            return;
        }
        let r = page(&HeaderMap::new(), false, MAIN_BASE);
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-cache");
        let etag = r.headers()[header::ETAG].clone();
        let mut h = HeaderMap::new();
        h.insert(header::IF_NONE_MATCH, etag);
        assert_eq!(
            page(&h, false, MAIN_BASE).status(),
            StatusCode::NOT_MODIFIED
        );
        // a share page is another document: its own ETag, its assets under the share prefix
        let s = page(&h, false, "/share/.cpr/ui");
        assert_eq!(s.status(), StatusCode::OK);
        assert_ne!(s.headers()[header::ETAG], h[header::IF_NONE_MATCH]);
        assert_eq!(
            asset("nope.js", &HeaderMap::new(), false).status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            asset("../Cargo.toml", &HeaderMap::new(), false).status(),
            StatusCode::NOT_FOUND
        );
    }
}
