//! Serving one file: conditional requests (ETag / Last-Modified → 304), single byte ranges
//! (including suffix ranges `bytes=-N`, which upstream gets partly wrong), `?dl`, `?txt`.
//!
//! Security: uploaded HTML/SVG/XML served same-origin would run script with the viewer's
//! session. Such types are served as `text/plain` unless the volume is a static site (some rule
//! grants `h` and none grants `w`: nobody can upload there, e.g. `/ui`). `nosniff` everywhere.

use std::os::unix::fs::FileExt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use fp_vfs::{OpenMode, Perms, Resolved, Volume};

use crate::error::ApiError;

pub struct Opts {
    pub head: bool,
    pub download: bool,
    pub as_text: bool,
}

pub async fn serve(r: Resolved, req: &HeaderMap, o: Opts) -> Result<Response, ApiError> {
    let (file, meta, r) = tokio::task::spawn_blocking(move || {
        let f = r.open(OpenMode::Read)?;
        let m = f.metadata()?;
        Ok::<_, std::io::Error>((f, m, r))
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
    .map_err(ApiError::from_io)?;
    if meta.is_dir() {
        return Err(ApiError::NotFound);
    }

    let size = meta.len();
    let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
    let name = r.rem.as_str().rsplit('/').next().unwrap_or("");
    let one = One {
        etag: etag(size, mtime),
        mtime,
        ctype: content_type(name, &r, o.as_text),
        // through a share, a file a browser would run (HTML, SVG, XML, scripts) is always a
        // download when opened directly (SECURITY §53); `?txt` still shows its text
        download_as: (o.download || (r.view.is_some() && !o.as_text && is_scriptable(name)))
            .then_some(name),
    };
    send(file, size, one, req, o.head)
}

/// What [`send`] says about a file besides its bytes.
pub(crate) struct One<'a> {
    pub etag: String,
    pub mtime: SystemTime,
    pub ctype: String,
    /// `Content-Disposition: attachment` with this name.
    pub download_as: Option<&'a str>,
}

/// An open file (`size` bytes) as a reply: validators, 304, one byte range, the body.
pub(crate) fn send(
    file: std::fs::File,
    size: u64,
    one: One,
    req: &HeaderMap,
    head: bool,
) -> Result<Response, ApiError> {
    let One {
        etag,
        mtime,
        ctype,
        download_as,
    } = one;
    let last_mod = http_date(mtime);

    let mut h = HeaderMap::new();
    let hv = |s: &str| HeaderValue::from_str(s).map_err(|_| ApiError::Internal("header".into()));
    h.insert(header::ETAG, hv(&etag)?);
    h.insert(header::LAST_MODIFIED, hv(&last_mod)?);
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );

    if not_modified(req, &etag, mtime) {
        return Ok(with_headers(StatusCode::NOT_MODIFIED, h, Body::empty()));
    }

    h.insert(header::CONTENT_TYPE, hv(&ctype)?);
    if let Some(name) = download_as {
        h.insert(
            header::CONTENT_DISPOSITION,
            hv(&crate::listing::attachment_disposition(name))?,
        );
    }

    let range = match req.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        Some(spec) if if_range_ok(req, &etag, mtime) => parse_range(spec, size)?,
        _ => None,
    };
    let (status, start, len) = match range {
        Some((a, b)) => {
            h.insert(header::CONTENT_RANGE, hv(&format!("bytes {a}-{b}/{size}"))?);
            (StatusCode::PARTIAL_CONTENT, a, b - a + 1)
        }
        None => (StatusCode::OK, 0, size),
    };
    h.insert(header::CONTENT_LENGTH, hv(&len.to_string())?);
    if head {
        return Ok(with_headers(status, h, Body::empty()));
    }

    Ok(with_headers(status, h, pread_body(file, start, len)))
}

/// Bytes `start..start + len` of `file` as a body: positioned reads (no seek, no shared offset)
/// of [`PIECE`] bytes on the blocking pool, the next piece already being read while the current
/// one is sent. One pool trip per piece and no thread held between pieces, so a slow client
/// costs nothing but its connection. A file that shrank underneath ends the body with an error.
fn pread_body(file: std::fs::File, start: u64, len: u64) -> Body {
    let file = Arc::new(file);
    let end = start + len;
    let first = (len > 0).then(|| read_piece(&file, start, end));
    let pieces = futures_util::stream::unfold((file, first), move |(file, next)| async move {
        let piece = match next?.await {
            Ok(Ok((off, b))) => (off, b),
            Ok(Err(e)) => return Some((Err(e), (file, None))),
            Err(e) => return Some((Err(std::io::Error::other(e)), (file, None))),
        };
        let (off, bytes) = piece;
        let after = off + bytes.len() as u64;
        let next = (after < end).then(|| read_piece(&file, after, end));
        Some((Ok(bytes), (file, next)))
    });
    Body::from_stream(pieces)
}

const PIECE: u64 = 512 * 1024;

type Piece = tokio::task::JoinHandle<std::io::Result<(u64, Bytes)>>;

fn read_piece(file: &Arc<std::fs::File>, off: u64, end: u64) -> Piece {
    let file = file.clone();
    tokio::task::spawn_blocking(move || {
        let mut buf = vec![0; (end - off).min(PIECE) as usize];
        file.read_exact_at(&mut buf, off)?;
        Ok((off, Bytes::from(buf)))
    })
}

fn with_headers(status: StatusCode, h: HeaderMap, body: Body) -> Response {
    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    *resp.headers_mut() = h;
    resp
}

/// Weak validators would be enough; size+mtime(ns) is what changes when content does.
pub(crate) fn etag(size: u64, mtime: SystemTime) -> String {
    let ns = mtime.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("\"{ns:x}-{size:x}\"")
}

fn not_modified(req: &HeaderMap, etag: &str, mtime: SystemTime) -> bool {
    if let Some(inm) = req.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
        return inm
            .split(',')
            .map(str::trim)
            .any(|t| t == "*" || t.trim_start_matches("W/") == etag);
    }
    req.get(header::IF_MODIFIED_SINCE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| httpdate::parse_http_date(s).ok())
        .is_some_and(|since| secs(mtime) <= secs(since))
}

fn if_range_ok(req: &HeaderMap, etag: &str, mtime: SystemTime) -> bool {
    match req.get(header::IF_RANGE).and_then(|v| v.to_str().ok()) {
        None => true,
        Some(v) if v.starts_with('"') => v == etag,
        Some(v) => httpdate::parse_http_date(v).is_ok_and(|d| secs(mtime) <= secs(d)),
    }
}

pub(crate) fn http_date(t: SystemTime) -> String {
    // httpdate panics before 1970 and at/after year 10000; a file's mtime is not ours to pick.
    const MAX: u64 = 253_402_300_799; // 9999-12-31T23:59:59Z
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        .min(MAX);
    httpdate::fmt_http_date(UNIX_EPOCH + std::time::Duration::from_secs(secs))
}

fn secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// One range → inclusive `(first, last)`. Several ranges: served whole (`None`), like upstream.
/// Unsatisfiable → 416.
fn parse_range(spec: &str, size: u64) -> Result<Option<(u64, u64)>, ApiError> {
    let Some(r) = spec.trim().strip_prefix("bytes=") else {
        return Ok(None);
    };
    if r.contains(',') {
        return Ok(None);
    }
    let bad = ApiError::RangeNotSatisfiable { size };
    let (a, b) = r.split_once('-').ok_or(ApiError::BadRequest("bad range"))?;
    let (a, b) = (a.trim(), b.trim());
    let num = |s: &str| {
        s.parse::<u64>()
            .map_err(|_| ApiError::BadRequest("bad range"))
    };
    let (first, last) = if a.is_empty() {
        // Suffix: the last N bytes (all of them if N > size).
        let n = num(b)?;
        if n == 0 || size == 0 {
            return Err(bad);
        }
        (size.saturating_sub(n), size - 1)
    } else {
        let first = num(a)?;
        let last = if b.is_empty() {
            size.saturating_sub(1)
        } else {
            num(b)?.min(size.saturating_sub(1))
        };
        (first, last)
    };
    if first >= size || first > last {
        return Err(bad);
    }
    Ok(Some((first, last)))
}

fn is_static_site(vol: &Volume) -> bool {
    // `granted()`: a subtraction (`h: -@acct`) takes HTML away, it does not make a site.
    vol.rules.iter().any(|r| r.granted().contains(Perms::HTML))
        && !vol.rules.iter().any(|r| r.granted().contains(Perms::WRITE))
}

/// A type a browser renders as a document that can run script: HTML, and every XML type.
/// By shape, not by list: browsers treat any `…/xml` or `…/…+xml` as an XML document
/// (WHATWG MIME Sniffing, "XML MIME type"), and XML runs `<script>` in the XHTML namespace, so
/// `.rss`, `.atom`, `.rdf`, `.kml`, `.gpx`, `.mathml` … are as active as `.html` and `.svg`.
fn is_active(mime: &mime_guess::Mime) -> bool {
    let sub = mime.subtype().as_str();
    let suffix = mime.suffix().map(|s| s.as_str());
    matches!(sub, "html" | "xml" | "xsl") || suffix == Some("xml") || sub.ends_with("+xml")
}

/// [`is_active`], or a script (a page elsewhere could load it from the share's origin).
fn is_scriptable(name: &str) -> bool {
    let mime = mime_guess::from_path(name).first_or_octet_stream();
    is_active(&mime) || mime.subtype() == "javascript" || mime.subtype() == "ecmascript"
}

/// The type `name` is served as, from `r`'s volume. Through a share a volume is never a static
/// site: the share's visitors are not the site's audience, and its HTML stays text.
pub(crate) fn content_type(name: &str, r: &Resolved, as_text: bool) -> String {
    const TEXT: &str = "text/plain; charset=utf-8";
    if as_text {
        return TEXT.into();
    }
    let mime = mime_guess::from_path(name).first_or_octet_stream();
    let ess = mime.essence_str();
    if is_active(&mime) && (r.view.is_some() || !is_static_site(&r.vol)) {
        return TEXT.into();
    }
    if mime.type_() == "text" || ess == "application/javascript" || ess == "application/json" {
        format!("{ess}; charset=utf-8")
    } else {
        ess.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `accs:` subtractions take perms away: `h: -@acct` must not make a static site (which
    /// serves active content inline), and `w: -bob` alone is not a writable volume either.
    #[test]
    fn a_subtraction_is_not_a_grant_for_static_sites() {
        let d = tempfile::tempdir().unwrap();
        let vol = |accs: &str| {
            let cfg = format!("[global]\n[/]\n  {}\n  accs:\n{accs}", d.path().display());
            let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
            let vfs = fp_vfs::Vfs::new(&cfg);
            vfs.volumes().next().unwrap().clone()
        };
        assert!(!is_static_site(&vol("    r: *\n    h: -@acct\n")));
        assert!(is_static_site(&vol("    rh: *\n")));
        assert!(is_static_site(&vol("    rh: *\n    w: -@acct\n")));
        assert!(!is_static_site(&vol("    rh: *\n    w: al\n")));
    }

    #[test]
    fn every_html_and_xml_type_is_active() {
        let active = |n: &str| is_active(&mime_guess::from_path(n).first_or_octet_stream());
        for n in [
            "a.html", "a.htm", "a.xhtml", "a.xht", "a.svg", "a.xml", "a.xsl", "a.xslt", "a.rss",
            "a.atom", "a.rdf", "a.kml", "a.gpx", "a.mathml", "a.dtd", "a.config",
        ] {
            assert!(active(n), "{n}: {:?}", mime_guess::from_path(n).first());
        }
        for n in [
            "a.txt", "a.js", "a.json", "a.png", "a.pdf", "a.mp4", "a.md", "a.css",
        ] {
            assert!(!active(n), "{n}");
        }
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-9", 100).unwrap(), Some((0, 9)));
        assert_eq!(parse_range("bytes=90-", 100).unwrap(), Some((90, 99)));
        assert_eq!(parse_range("bytes=-10", 100).unwrap(), Some((90, 99)));
        assert_eq!(
            parse_range("bytes=-500", 100).unwrap(),
            Some((0, 99)),
            "suffix larger than the file"
        );
        assert_eq!(parse_range("bytes=50-5000", 100).unwrap(), Some((50, 99)));
        assert_eq!(parse_range("bytes=0-1,5-6", 100).unwrap(), None);
        assert!(matches!(
            parse_range("bytes=100-", 100),
            Err(ApiError::RangeNotSatisfiable { .. })
        ));
        assert!(matches!(
            parse_range("bytes=-0", 100),
            Err(ApiError::RangeNotSatisfiable { .. })
        ));
        assert!(matches!(
            parse_range("bytes=5-1", 100),
            Err(ApiError::RangeNotSatisfiable { .. })
        ));
        assert!(parse_range("bytes=x-1", 100).is_err());
        assert_eq!(parse_range("items=0-1", 100).unwrap(), None);
    }

    /// Property (audit §2 fuzz pass): a range the parser hands to the file reader is always
    /// inside the file, and agrees with RFC 9110's reading of `first-last` / `first-` / `-suffix`.
    mod range_props {
        use proptest::prelude::*;

        use super::*;

        fn num() -> impl Strategy<Value = String> {
            prop_oneof![
                (0u64..200).prop_map(|n| n.to_string()),
                any::<u64>().prop_map(|n| n.to_string()),
                Just("18446744073709551616".to_owned()), // u64::MAX + 1
                Just(String::new()),
                "[ 0-9+-]{0,4}",
            ]
        }

        fn spec() -> impl Strategy<Value = String> {
            prop_oneof![
                4 => (num(), num()).prop_map(|(a, b)| format!("bytes={a}-{b}")),
                1 => any::<String>(),
                1 => "bytes=[0-9, -]{0,12}",
            ]
        }

        proptest! {
            #[test]
            fn served_ranges_lie_inside_the_file(spec in spec(), size in prop_oneof![0u64..200, any::<u64>()]) {
                if let Ok(Some((first, last))) = parse_range(&spec, size) {
                    prop_assert!(first <= last && last < size, "{spec} on {size}: {first}-{last}");
                    // the model: an explicit pair is clamped at the end only; a suffix is the tail
                    let r = spec.trim().strip_prefix("bytes=").unwrap();
                    let (a, b) = r.split_once('-').unwrap();
                    let (a, b) = (a.trim(), b.trim());
                    if a.is_empty() {
                        let n: u64 = b.parse().unwrap();
                        prop_assert_eq!((first, last), (size.saturating_sub(n), size - 1));
                    } else {
                        prop_assert_eq!(first, a.parse::<u64>().unwrap());
                        let want = if b.is_empty() { size - 1 } else { b.parse::<u64>().unwrap().min(size - 1) };
                        prop_assert_eq!(last, want);
                    }
                }
            }
        }
    }
}
