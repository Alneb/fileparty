//! Cross-site request forgery guard (upstream `_cors`): every request except GET, HEAD and
//! OPTIONS must come from our own origin, from an origin listed in `acao`, or carry a `PW:`
//! header — or come from something that is not a browser at all.
//!
//! Why it matters behind a signing-in proxy: when nginx signs every request from a VPN in as `admin`
//! (`Remote-User`), a request a foreign web page makes the browser send included. Without this
//! check such a page could upload, move or delete as admin.
//!
//! Rules, as upstream (`httpcli._cors`):
//! - no `Origin`: a non-browser client (curl, rclone, WebDAV) — passes; unless
//!   `Sec-Fetch-Site: cross-…` says a browser stripped it (sandboxed iframe) — refused;
//! - `Origin` equal to `<proto>://<host>` (ports and a trailing slash ignored), or listed in
//!   `acao` — passes;
//! - a `PW:` header — passes: a foreign page can only send one after a CORS preflight, and our
//!   OPTIONS reply allows no foreign origin;
//! - anything else (including `Origin: null`) — 403.
//!
//! Kept central in `dispatch` so that no handler can forget it.

use crate::ctx::Ctx;

/// The verdict for one request.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// GET/HEAD/OPTIONS: reads; never checked.
    Safe,
    NotBrowser,
    SameOrigin,
    /// Listed in `acao`, or authenticated by a `PW:` header.
    Allowed,
    /// Refused; the origin as sent (for the log).
    Foreign(String),
}

/// `scheme://host` without a port or trailing slash, lowercased.
fn normalise(origin: &str) -> String {
    let o = origin.trim_end_matches('/').to_ascii_lowercase();
    // strip `:port` after the host (not the `:` of the scheme, not inside an IPv6 `[…]`)
    match o.rsplit_once(':') {
        Some((head, port))
            if head.contains("://")
                && !port.is_empty()
                && port.len() <= 5
                && port.bytes().all(|b| b.is_ascii_digit()) =>
        {
            head.to_owned()
        }
        _ => o,
    }
}

pub(crate) fn check(ctx: &Ctx, method: &axum::http::Method) -> Verdict {
    use axum::http::Method;
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return Verdict::Safe;
    }
    let h = |k: &str| ctx.headers.get(k).and_then(|v| v.to_str().ok());
    let Some(origin) = h("origin") else {
        return match h("sec-fetch-site") {
            Some(s) if s.to_ascii_lowercase().starts_with("cross") => {
                Verdict::Foreign("(stripped)".into())
            }
            _ => Verdict::NotBrowser,
        };
    };
    let o = normalise(origin);
    if o == normalise(&crate::write::origin(ctx)) {
        return Verdict::SameOrigin;
    }
    let acao = &ctx.snap.config.global.acao;
    if ctx.headers.contains_key("pw") || acao.iter().any(|a| normalise(a) == o) {
        return Verdict::Allowed;
    }
    Verdict::Foreign(origin.to_owned())
}

#[cfg(test)]
mod tests {
    use super::normalise;

    #[test]
    fn origins_normalise_like_upstream() {
        assert_eq!(
            normalise("https://Files.Example:8443/"),
            "https://files.example"
        );
        assert_eq!(normalise("http://[::1]:3923"), "http://[::1]");
        assert_eq!(normalise("http://[::1]"), "http://[::1]");
        assert_eq!(normalise("null"), "null");
    }
}
