//! Upstream's per-client 304 workarounds, chosen on the control panel and kept in a cookie:
//! `k304` closes the connection after every 304 (buggy proxies that hang on a bodiless reply),
//! `no304` never answers 304 (buggy browser caches). One layer handles both for every route:
//! `no304` drops the request's validators, so no handler can match them; `k304` marks a 304 reply
//! `Connection: close`, which hyper honours.
//!
//! Also `GET /?setck=<k>=<v>` (set one of these client cookies) and `GET /?reset` (clear them all).

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::AppState;
use crate::ctx::cookie_value;

/// The client cookies upstream's `?reset` clears (its `ALL_COOKIES`).
const ALL_COOKIES: [&str; 8] = [
    "cplng", "cppwd", "cppws", "dots", "idxh", "js", "k304", "no304",
];

/// 299 days, as upstream.
const KEEP: u64 = 86400 * 299;

pub(crate) fn k304(st: &AppState, h: &HeaderMap) -> bool {
    st.snap
        .load()
        .config
        .global
        .stock
        .k304
        .on(cookie_value(h, "k304").as_deref())
}

pub(crate) fn no304(st: &AppState, h: &HeaderMap) -> bool {
    st.snap
        .load()
        .config
        .global
        .stock
        .no304
        .on(cookie_value(h, "no304").as_deref())
}

pub(crate) async fn layer(State(st): State<AppState>, mut req: Request, next: Next) -> Response {
    let close = k304(&st, req.headers());
    if no304(&st, req.headers()) {
        let h = req.headers_mut();
        h.remove(header::IF_NONE_MATCH);
        h.remove(header::IF_MODIFIED_SINCE);
    }
    let mut resp = next.run(req).await;
    if close && resp.status() == StatusCode::NOT_MODIFIED {
        resp.headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    resp
}

fn cookie(k: &str, v: &str, keep: bool) -> String {
    let age = if keep { KEEP } else { 0 };
    format!("{k}={v}; Path=/; Max-Age={age}; SameSite=Lax")
}

/// Cookies `?setck` may never touch: the session cookies. Upstream lets `?setck=cppwd=x` through
/// (its cookie *is* the password there); here a link could use it to overwrite or delete a
/// visitor's sign-in cookie — a log-out by link, as a GET that the CSRF guard does not see
/// (docs/SECURITY.md §65). Signing out has its own routes.
const NOT_SETTABLE: [&str; 2] = ["cppwd", "cppws"];

/// `?setck=k304=y`: as upstream, at most 9 characters of `[0-9a-z=]`, one `=`; `""`/`x` delete.
/// With `?cc` the browser goes back to the control panel's settings.
pub(crate) fn setck(value: &str, back: bool) -> Response {
    let ok = value.len() <= 9
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'='));
    let Some((k, v)) = value
        .split_once('=')
        .filter(|(k, v)| ok && !k.is_empty() && !v.contains('=') && !NOT_SETTABLE.contains(k))
    else {
        return (StatusCode::BAD_REQUEST, "illegal value\n").into_response();
    };
    let ck = cookie(k, v, !matches!(v, "" | "x"));
    let mut h = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&ck) {
        h.insert(header::SET_COOKIE, v);
    }
    if back {
        h.insert(header::LOCATION, HeaderValue::from_static("/?h#cc"));
        return (StatusCode::FOUND, h).into_response();
    }
    (StatusCode::OK, h, "o7\n").into_response()
}

/// `?reset`: clear every client cookie the request carries (the session cookie too, as upstream:
/// "reset client settings" signs the browser out), then back to the control panel.
pub(crate) fn reset(req: &HeaderMap) -> Response {
    let mut h = HeaderMap::new();
    for k in ALL_COOKIES {
        if cookie_value(req, k).is_some()
            && let Ok(v) = HeaderValue::from_str(&cookie(k, "x", false))
        {
            h.append(header::SET_COOKIE, v);
        }
    }
    h.insert(header::LOCATION, HeaderValue::from_static("/?h#cc"));
    (StatusCode::FOUND, h).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setck_rules() {
        assert_eq!(setck("k304=y", false).status(), StatusCode::OK);
        assert_eq!(setck("no304=n", true).status(), StatusCode::FOUND);
        for bad in [
            "k304",
            "=y",
            "a=b=c",
            "k304=Y",
            "abcdefghij=y",
            "k;x=y",
            "k304=y\r\n",
            "cppwd=x",
            "cppws=abc",
        ] {
            assert_eq!(setck(bad, false).status(), StatusCode::BAD_REQUEST, "{bad}");
        }
        let r = setck("k304=x", false);
        let ck = r.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(ck.contains("Max-Age=0"), "{ck}");
    }
}
