//! Response compression (gzip / brotli / zstd, as the client accepts) for what the server
//! generates: folder listings (JSON, text), HTML pages and the app's own JS/CSS/wasm.
//!
//! Measured on the reference deployment (2026-12-06): a 10 KB listing gzips to 2.1 KB — listings of big folders
//! are the bulk of what browsing transfers, and none was compressed (the reverse proxy passes
//! them through). Never compressed:
//! - file downloads (they carry `Accept-Ranges`): Range / resume and sendfile must keep working,
//!   and most media is compressed already;
//! - anything without a known length (`?tail`, archives, streams): a compressor buffers, which
//!   would delay a live stream;
//! - small bodies (< 1 KiB) and every status but 200.

use axum::http::{HeaderMap, StatusCode, header};
use tower_http::compression::CompressionLayer;

/// Content types worth compressing (text-like; everything else is binary or compressed).
const TYPES: &[&str] = &[
    "application/json",
    "text/html",
    "text/plain",
    "text/css",
    "text/javascript",
    "application/javascript",
    "image/svg+xml",
    "application/wasm",
    "application/xml",
    "text/xml",
];

/// The decision, from the status, headers and the body's exact size (a body of unknown size —
/// a stream — is never compressed).
fn compressible(status: StatusCode, h: &HeaderMap, size: Option<u64>) -> bool {
    if status != StatusCode::OK || h.contains_key(header::ACCEPT_RANGES) {
        return false;
    }
    let len = size.or_else(|| {
        h.get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
    });
    let ctype = h
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    len.is_some_and(|n| n >= 1024) && TYPES.iter().any(|t| ctype.starts_with(t))
}

/// [`compressible`] as tower-http's predicate (the trait, not a closure: only the trait sees
/// the body, and axum leaves Content-Length to hyper, so the size is the body's).
#[derive(Clone, Copy)]
pub(crate) struct Generated;

impl tower_http::compression::Predicate for Generated {
    fn should_compress<B: http_body::Body>(&self, r: &axum::http::Response<B>) -> bool {
        compressible(r.status(), r.headers(), r.body().size_hint().exact())
    }
}

pub(crate) fn layer() -> CompressionLayer<Generated> {
    CompressionLayer::new().compress_when(Generated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn h(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(k.clone(), HeaderValue::from_str(v).unwrap());
        }
        m
    }

    #[test]
    fn only_generated_text_of_known_size() {
        let ok = |s, m: &HeaderMap| compressible(s, m, None);
        let json = h(&[
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_LENGTH, "10002"),
        ]);
        assert!(ok(StatusCode::OK, &json));
        // a file download (even a .json file) keeps ranges and sendfile
        let mut file = json.clone();
        file.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        assert!(!ok(StatusCode::OK, &file));
        // streams (no length), tiny bodies, other statuses, binary types
        assert!(!ok(
            StatusCode::OK,
            &h(&[(header::CONTENT_TYPE, "text/plain")])
        ));
        assert!(!ok(
            StatusCode::OK,
            &h(&[
                (header::CONTENT_TYPE, "text/html"),
                (header::CONTENT_LENGTH, "200")
            ])
        ));
        assert!(!ok(StatusCode::PARTIAL_CONTENT, &json));
        assert!(!ok(
            StatusCode::OK,
            &h(&[
                (header::CONTENT_TYPE, "application/zip"),
                (header::CONTENT_LENGTH, "99999")
            ])
        ));
    }
}
