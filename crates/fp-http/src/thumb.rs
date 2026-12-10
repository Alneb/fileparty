//! `?th[=<spec>]`: a file's thumbnail, or a folder's (its cover picture).
//!
//! No thumbnail → 200 with upstream's placeholder: an SVG tile naming the extension (`folder`
//! for folders), coloured by it, plus `X-Thumb: none` so clients need not sniff. A 404 here
//! broke upstream's stock grid view (plain `<img src=?th>`) and filled the browser console.
//! A thumbnail needs `g` on a file (the same as downloading it) and `r` on a folder (its
//! cover is chosen from the listing).
//!
//! `?th=opus|owa|caf|mp3|flac|wav` is not a picture but the file's audio transcoded for a
//! player ([`audio`]); it cannot be made → 415, as upstream.
//!
//! `?th=subs` (a video's text subtitle streams, JSON) and `?th=vtt&sub=N` (stream N as WebVTT)
//! are for the web player ([`subtitles`]; fp_thumb::subs). Not upstream's.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use fp_thumb::{
    AudioFmt, AudioJob, Fit, Job, Kind, OutFmt, Spec, SubsJob, SubsWhat, Thumber, kind_of,
};
use fp_vfs::{OpenMode, Perms, Resolved, VfsError};

use crate::AppState;
use crate::ctx::Ctx;
use crate::error::ApiError;

/// Marks "no thumbnail" inside this module; [`serve`] turns it into the placeholder.
fn none() -> Response {
    (StatusCode::NOT_FOUND, [("x-thumb", "none")]).into_response()
}

/// Upstream's `tx_ico` label: the extension (up to two parts of at most 7 characters, as
/// `tar.gz`), `folder` for folders, `unk` when there is none.
fn ico_label(name: &str, is_dir: bool) -> String {
    if is_dir {
        return "folder".into();
    }
    let bad = |v: &str| {
        v.chars().count() > 7
            || v.chars().any(|c| "[](){}/ ".contains(c))
            || v.chars()
                .all(|c| c.is_ascii_digit() || c == '_' || c == '-')
    };
    let mut parts: Vec<&str> = name.split('.').rev().collect();
    parts.pop(); // the stem
    let mut ext = String::new();
    for v in parts {
        if bad(v) {
            break;
        }
        ext = format!("{v}.{ext}");
    }
    // upstream encodes the label as ASCII with `?` for the rest before drawing it
    let ext: String = ext
        .trim_end_matches('.')
        .chars()
        .map(|c| if c.is_ascii() { c } else { '?' })
        .collect();
    match ext.len() {
        0 => "unk".into(),
        n if n > 11 => format!("~{}", &ext[n - 9..]),
        _ => ext,
    }
}

/// The placeholder tile (upstream's SVG: dark background, bright text, hue from the label).
/// Upstream takes the hue from SHA-1 of the label; SHA-256 here (no SHA-1 crate in the tree),
/// so a given extension gets a different, equally stable colour. 100×80 = the default
/// `th-size` 320x256 ratio.
pub(crate) fn placeholder(name: &str, is_dir: bool) -> Response {
    let label = ico_label(name, is_dir);
    let d = <sha2::Sha256 as sha2::Digest>::digest(label.as_bytes());
    let hue = f64::from(d[2]) / 256.0;
    let hex = |s: f64, v: f64| {
        let (r, g, b) = hsv(hue, s, v);
        format!("{r:02x}{g:02x}{b:02x}")
    };
    let esc = label
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let svg = format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<svg version="1.1" viewBox="0 0 100 80" xmlns="http://www.w3.org/2000/svg"><g>
<rect width="100%" height="100%" fill="#{}" />
<text x="50%" y="50%" dominant-baseline="middle" text-anchor="middle" xml:space="preserve"
  fill="#{}" font-family="monospace" font-size="14px" style="letter-spacing:.5px">{esc}</text>
</g></svg>
"##,
        hex(1.0, 0.3),
        hex(1.0, 1.0)
    );
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "max-age=3600"),
            (header::HeaderName::from_static("x-thumb"), "none"),
        ],
        svg,
    )
        .into_response()
}

fn hsv(h: f64, s: f64, v: f64) -> (u8, u8, u8) {
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    let (r, g, b) = match i as i64 % 6 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    let c = |x: f64| (x * 255.0) as u8;
    (c(r), c(g), c(b))
}

pub async fn serve(
    st: &AppState,
    ctx: &Arc<Ctx>,
    r: Resolved,
    is_dir: bool,
) -> Result<Response, ApiError> {
    let name = r
        .rem
        .as_str()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_owned();
    if let Some(want) = ctx.query.get("th").and_then(AudioFmt::parse) {
        return audio(st, ctx, r, is_dir, want).await;
    }
    match ctx.query.get("th") {
        Some("subs") => return subtitles(st, ctx, r, is_dir, Some(SubsWhat::List)).await,
        Some("vtt") => {
            let n = ctx.query.get("sub").and_then(|n| n.parse().ok());
            return subtitles(st, ctx, r, is_dir, n.map(SubsWhat::Track)).await;
        }
        _ => {}
    }
    let resp = serve_inner(st, ctx, r, is_dir).await?;
    if resp.status() == StatusCode::NOT_FOUND && resp.headers().contains_key("x-thumb") {
        return Ok(placeholder(&name, is_dir));
    }
    Ok(resp)
}

async fn serve_inner(
    st: &AppState,
    ctx: &Arc<Ctx>,
    r: Resolved,
    is_dir: bool,
) -> Result<Response, ApiError> {
    let need = if is_dir { Perms::READ } else { Perms::GET };
    if !r.perms.contains(need) {
        return Err(ApiError::from_vfs(
            VfsError::Forbidden { needed: need },
            ctx.signed_in(),
        ));
    }
    let Some(th) = st.thumbs.clone() else {
        return Ok(none());
    };
    let flags = r.vol.flags.thumbs;
    let fit = if flags.crop { Fit::Crop } else { Fit::Contain };
    let Some(spec) = Spec::parse(ctx.query.get("th").unwrap_or(""), fit) else {
        return Ok(none());
    };
    if !flags.enabled {
        return Ok(none());
    }
    let target = if is_dir {
        match cover(ctx, r).await? {
            Some(c) => c,
            None => return Ok(none()),
        }
    } else {
        r
    };
    let Some(job) = job_for(&th, &target, spec).await? else {
        return Ok(none());
    };
    let Some(thumb) = th.get(job).await else {
        return Ok(none());
    };
    let etag = format!("\"th-{}\"", thumb.etag);
    let fresh = ctx
        .headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag));
    let mut resp = if fresh {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let data = tokio::fs::read(&thumb.path)
            .await
            .map_err(ApiError::from_io)?;
        ([(header::CONTENT_TYPE, thumb.fmt.mime())], data).into_response()
    };
    let h = resp.headers_mut();
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    if let Ok(v) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, v);
    }
    Ok(resp)
}

/// A file's first audio stream (an audio file or a video), transcoded to `want` (or what the
/// server answers it with: caf/owa → mp3 when those are off or unavailable). Needs `g`, like
/// downloading the file; `dthumb` turns it off with the thumbnails, as upstream. Served with
/// byte ranges so players can seek.
async fn audio(
    st: &AppState,
    ctx: &Arc<Ctx>,
    r: Resolved,
    is_dir: bool,
    want: AudioFmt,
) -> Result<Response, ApiError> {
    if !r.perms.contains(Perms::GET) {
        return Err(ApiError::from_vfs(
            VfsError::Forbidden { needed: Perms::GET },
            ctx.signed_in(),
        ));
    }
    let unsupported = || {
        Ok((
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "cannot transcode this file to that format here\n",
        )
            .into_response())
    };
    let Some(th) = st.thumbs.clone() else {
        return unsupported();
    };
    let ext = r
        .rem
        .as_str()
        .rsplit_once('.')
        .map_or("", |(_, e)| e)
        .to_ascii_lowercase();
    let media = matches!(kind_of(&ext), Some(Kind::Audio | Kind::Video));
    if is_dir || !media || !r.vol.flags.thumbs.enabled {
        return unsupported();
    }
    let th2 = th.clone();
    let Some(fmt) = tokio::task::spawn_blocking(move || th2.settings().audio_format(want))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
    else {
        return unsupported();
    };
    let file = open_source(&r).await?;
    let job = AudioJob {
        hist: r.vol.hist.clone(),
        rel: r.rem.as_str().to_owned(),
        file,
        fmt,
    };
    let Some(a) = th.audio(job).await else {
        return unsupported();
    };
    let etag = format!("\"ac-{}\"", a.etag);
    let mut resp = send_cached(ctx, &r, a.path.clone(), etag, a.fmt.mime()).await?;
    if let Ok(v) = HeaderValue::from_str(a.fmt.extension()) {
        resp.headers_mut().insert("x-transcode", v);
    }
    Ok(resp)
}

/// How long a subtitle request waits for a run before answering 202: under the proxies' 60 s.
const SUBS_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// `?th=subs` / `?th=vtt&sub=N`. Extracting a stream reads the whole video, which can take
/// minutes the first time: past [`SUBS_WAIT`] the answer is 202 with `Retry-After` while the
/// run goes on, and the client asks again (it then joins the run, or finds it cached).
async fn subtitles(
    st: &AppState,
    ctx: &Arc<Ctx>,
    r: Resolved,
    is_dir: bool,
    what: Option<SubsWhat>,
) -> Result<Response, ApiError> {
    if !r.perms.contains(Perms::GET) {
        return Err(ApiError::from_vfs(
            VfsError::Forbidden { needed: Perms::GET },
            ctx.signed_in(),
        ));
    }
    let none = || Ok((StatusCode::NOT_FOUND, "no such subtitles here\n").into_response());
    let (Some(what), Some(th)) = (what, st.thumbs.clone()) else {
        return none();
    };
    let ext = r
        .rem
        .as_str()
        .rsplit_once('.')
        .map_or("", |(_, e)| e)
        .to_ascii_lowercase();
    if is_dir || kind_of(&ext) != Some(Kind::Video) || !r.vol.flags.thumbs.enabled {
        return none();
    }
    let file = open_source(&r).await?;
    let job = SubsJob {
        hist: r.vol.hist.clone(),
        rel: r.rem.as_str().to_owned(),
        file,
        what,
    };
    let made = match tokio::time::timeout(SUBS_WAIT, th.subs(job)).await {
        Ok(Some(m)) => m,
        Ok(None) => return none(),
        Err(_) => {
            return Ok((
                StatusCode::ACCEPTED,
                [
                    (header::RETRY_AFTER, "5"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                "making the subtitles: ask again\n",
            )
                .into_response());
        }
    };
    let etag = format!("\"sb-{}\"", made.etag);
    send_cached(ctx, &r, made.path, etag, made.what.mime()).await
}

/// The source file, opened for a tool.
async fn open_source(r: &Resolved) -> Result<std::fs::File, ApiError> {
    let r = r.clone();
    tokio::task::spawn_blocking(move || r.open(OpenMode::Read))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map_err(ApiError::from_io)
}

/// A cache entry made from `src`, with byte ranges and the ETag given.
async fn send_cached(
    ctx: &Arc<Ctx>,
    src: &Resolved,
    path: std::path::PathBuf,
    etag: String,
    ctype: &str,
) -> Result<Response, ApiError> {
    let src = src.clone();
    let (file, len, mtime) = tokio::task::spawn_blocking(move || {
        let f = std::fs::File::open(&path)?;
        let len = f.metadata()?.len();
        // Last-Modified: the source's; the entry's own mtime is the cleaner's "last used" mark
        let mtime = src.metadata()?.modified()?;
        Ok::<_, std::io::Error>((f, len, mtime))
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
    .map_err(ApiError::from_io)?;
    let one = crate::file::One {
        etag,
        mtime,
        ctype: ctype.to_owned(),
        download_as: None,
    };
    crate::file::send(file, len, one, &ctx.headers, false)
}

/// A folder's picture: a `th-covers` name (any case, also as a dotfile), else the first
/// picture in it by name. Each candidate is resolved like any other path, so a share or the
/// caller's permissions limit it the same way.
async fn cover(ctx: &Arc<Ctx>, dir: Resolved) -> Result<Option<Resolved>, ApiError> {
    let covers = ctx.snap.config.global.thumbs.covers.clone();
    let c = ctx.clone();
    tokio::task::spawn_blocking(move || {
        let listing = dir.list().map_err(ApiError::from_io)?;
        let names: Vec<String> = listing
            .entries
            .iter()
            .filter(|e| !e.is_dir)
            .map(|e| e.name.clone())
            .collect();
        let named = covers.iter().find_map(|want| {
            names.iter().find(|n| {
                let n = n.strip_prefix('.').unwrap_or(n);
                n.eq_ignore_ascii_case(want)
            })
        });
        let picture = |n: &&String| {
            let ext = n.rsplit_once('.').map_or("", |(_, e)| e);
            matches!(kind_of(ext), Some(Kind::Raster(_) | Kind::Jxl)) && !n.starts_with('.')
        };
        let first_pic = || {
            let mut pics: Vec<&String> = names.iter().filter(picture).collect();
            pics.sort();
            pics.first().copied()
        };
        let Some(name) = named.or_else(first_pic) else {
            return Ok(None);
        };
        let Ok(vp) = c.vpath.join(name) else {
            return Ok(None);
        };
        Ok(c.snap.vfs.resolve(&vp, &c.id, Perms::GET).ok())
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
}

/// `GET /.cpr/th-src/<token>/<name>`: the file lent to the office converter (single use).
pub async fn handout(thumbs: Option<Arc<Thumber>>, token: &str) -> Response {
    let Some(mut file) = thumbs
        .as_ref()
        .and_then(|t| t.settings().office.as_ref())
        .and_then(|r| r.handouts.take(token))
        .map(|(f, _)| f)
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // The lent handle shares its offset with the one the preview reader used.
    if std::io::Seek::rewind(&mut file).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let body = Body::from_stream(tokio_util::io::ReaderStream::new(
        tokio::fs::File::from_std(file),
    ));
    (
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (header::CONTENT_LENGTH, len.to_string()),
        ],
        body,
    )
        .into_response()
}

/// The thumbnail job for a file, or `None` when the volume's flags, this server's tools or the
/// file's kind give it no picture of that shape. Shared by `?th=` and the startup pregen.
pub(crate) async fn job_for(
    th: &Arc<Thumber>,
    target: &fp_vfs::Resolved,
    spec: Spec,
) -> Result<Option<Job>, ApiError> {
    let flags = target.vol.flags.thumbs;
    if !flags.enabled {
        return Ok(None);
    }
    let name = target.rem.as_str().rsplit('/').next().unwrap_or("");
    let ext = name
        .rsplit_once('.')
        .map_or("", |(_, e)| e)
        .to_ascii_lowercase();
    let Some(kind) = kind_of(&ext) else {
        return Ok(None);
    };
    let wanted = match kind {
        Kind::Video => flags.video,
        // An audio file's cover is a picture.
        _ => flags.images,
    };
    if !wanted || !th.settings().can(kind) {
        return Ok(None);
    }
    if spec.fmt == OutFmt::Jxl {
        // probed once (a real encode), so off the async threads
        let th2 = th.clone();
        let jxl = tokio::task::spawn_blocking(move || th2.settings().can_jxl())
            .await
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        if !jxl {
            return Ok(None);
        }
    }
    let t2 = target.clone();
    let file = tokio::task::spawn_blocking(move || t2.open(OpenMode::Read))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map_err(ApiError::from_io)?;
    Ok(Some(Job {
        hist: target.vol.hist.clone(),
        rel: target.rem.as_str().to_owned(),
        file,
        kind,
        ext,
        spec,
        size: flags.size,
        quality: flags.quality,
        spectro: flags.spectro,
        spectro_log: flags.spectro_log,
    }))
}

#[cfg(test)]
mod ico_tests {
    use super::*;

    #[test]
    fn labels_like_upstream() {
        assert_eq!(ico_label("a.txt", false), "txt");
        assert_eq!(ico_label("a.tar.gz", false), "tar.gz");
        assert_eq!(ico_label("README", false), "unk");
        assert_eq!(ico_label("x.2024.mkv", false), "mkv");
        assert_eq!(ico_label("x.verylongext", false), "unk");
        assert_eq!(ico_label("a..txt", false), "txt");
        assert_eq!(ico_label("sub", true), "folder");
        // non-ASCII must not panic on the `~` cut; it is drawn as `?`
        assert_eq!(ico_label("a.ñañañ.ññññññ", false), "~a?.??????");
    }

    #[test]
    fn placeholder_is_an_svg_tile() {
        let r = placeholder("a<b>.txt", false);
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()["content-type"], "image/svg+xml");
        assert_eq!(r.headers()["x-thumb"], "none");
    }
}
