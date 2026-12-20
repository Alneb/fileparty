//! Text subtitle streams inside a video, for the web player (`?th=subs`, `?th=vtt&s=N`):
//! the list (ffprobe) and one stream as WebVTT (ffmpeg), both cached beside the transcodes
//! (`<hist>/ac/`). Browsers play an MKV's picture and sound but drop its subtitle streams.
//!
//! Picture subtitles (Blu-ray PGS, DVD VobSub, DVB) are not listed: WebVTT is text, and turning
//! pictures into text would need OCR. Extracting a stream reads the whole file (its packets are
//! spread over it), so on a large movie the first request takes minutes; the result is cached.

use std::fs::File;
use std::time::Duration;

use fp_sandbox::{FFMPEG_INPUT, Sandbox, Tools};

use crate::ThumbError;

/// Largest subtitle file kept (a feature film's is well under 1 MiB).
pub const MAX_OUT: u64 = 64 << 20;

/// Wall-clock limit for one extraction: a full read of a 30 GiB file from a spinning disk.
/// CPU stays low (the sandbox's own CPU limit still applies): it is reading, not decoding.
pub const EXTRACT_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// What a client asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubsWhat {
    /// The text subtitle streams, as JSON.
    List,
    /// The `n`-th subtitle stream (ffmpeg's `0:s:n`, counting picture streams too) as WebVTT.
    Track(u32),
}

impl SubsWhat {
    pub fn extension(self) -> &'static str {
        match self {
            SubsWhat::List => "json",
            SubsWhat::Track(_) => "vtt",
        }
    }
    pub fn mime(self) -> &'static str {
        match self {
            SubsWhat::List => "application/json",
            SubsWhat::Track(_) => "text/vtt; charset=utf-8",
        }
    }
    /// Part of the cache key.
    pub(crate) fn key(self) -> String {
        match self {
            SubsWhat::List => "list".into(),
            SubsWhat::Track(n) => format!("s{n}"),
        }
    }
}

/// Codecs ffmpeg can write as WebVTT. A list of the text ones rather than of the picture ones:
/// an unknown codec is left out instead of failing later.
pub fn is_text(codec: &str) -> bool {
    matches!(
        codec,
        "subrip"
            | "srt"
            | "ass"
            | "ssa"
            | "webvtt"
            | "mov_text"
            | "text"
            | "microdvd"
            | "subviewer"
            | "subviewer1"
            | "sami"
            | "realtext"
            | "mpl2"
            | "pjs"
            | "vplayer"
            | "jacosub"
            | "stl"
    )
}

/// ffprobe's JSON (`-select_streams s`) → the list the player gets:
/// `[{"s": n, "codec", "lang", "title", "forced", "default"}]`, text streams only. `s` counts
/// every subtitle stream in file order, as ffmpeg's `0:s:n` does.
pub fn parse_list(probe: &[u8]) -> Result<Vec<u8>, ThumbError> {
    let j: serde_json::Value =
        serde_json::from_slice(probe).map_err(|e| ThumbError::Decode(format!("ffprobe: {e}")))?;
    let empty = Vec::new();
    let streams = j["streams"].as_array().unwrap_or(&empty);
    let flag = |v: &serde_json::Value| v.as_u64().unwrap_or(0) == 1;
    let tag = |s: &serde_json::Value, k: &str| s["tags"][k].as_str().unwrap_or("").to_owned();
    let out: Vec<serde_json::Value> = streams
        .iter()
        .enumerate()
        .filter(|(_, s)| is_text(s["codec_name"].as_str().unwrap_or("")))
        .map(|(n, s)| {
            serde_json::json!({
                "s": n,
                "codec": s["codec_name"],
                "lang": tag(s, "language"),
                "title": tag(s, "title"),
                "forced": flag(&s["disposition"]["forced"]),
                "default": flag(&s["disposition"]["default"]),
            })
        })
        .collect();
    serde_json::to_vec(&out).map_err(|e| ThumbError::Decode(e.to_string()))
}

/// The list as JSON bytes (never empty: no streams is `[]`, which caches as an answer).
pub(crate) fn list(
    file: &File,
    sandbox: &Sandbox,
    tools: &Tools,
    timeout: Duration,
) -> Result<Vec<u8>, ThumbError> {
    let probe = tools.ffprobe.as_deref().ok_or(ThumbError::Unsupported)?;
    let mut args = vec![
        "-v",
        "error",
        "-select_streams",
        "s",
        "-show_entries",
        "stream=codec_name:stream_tags=language,title:stream_disposition=default,forced",
        "-of",
        "json",
    ];
    args.extend(FFMPEG_INPUT);
    let out = sandbox.run(probe, &args, file.try_clone()?, timeout, 4 << 20)?;
    parse_list(&out)
}

/// Subtitle stream `n` as WebVTT into `out`; returns the bytes written.
pub(crate) fn extract(
    file: &File,
    n: u32,
    sandbox: &Sandbox,
    tools: &Tools,
    out: &File,
) -> Result<u64, ThumbError> {
    let ff = tools.ffmpeg.as_deref().ok_or(ThumbError::Unsupported)?;
    let map = format!("0:s:{n}");
    let mut args = vec!["-nostdin", "-v", "error", "-hide_banner"];
    args.extend(FFMPEG_INPUT);
    args.extend([
        "-map", &map, "-c:s", "webvtt", "-f", "webvtt", "-fd", "1", "fd:",
    ]);
    Ok(sandbox.run_to(ff, &args, file.try_clone()?, out, EXTRACT_TIMEOUT, MAX_OUT)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real ffprobe output shape (a Blu-ray rip: PGS, then SRT and ASS).
    #[test]
    fn list_keeps_text_streams_and_counts_all() {
        let probe = br#"{"programs":[],"streams":[
            {"codec_name":"hdmv_pgs_subtitle","disposition":{"default":1,"forced":0},"tags":{"language":"spa"}},
            {"codec_name":"subrip","disposition":{"default":0,"forced":1},"tags":{"language":"spa","title":"Forzados"}},
            {"codec_name":"ass","disposition":{"default":0,"forced":0},"tags":{"language":"eng"}}
        ]}"#;
        let v: serde_json::Value = serde_json::from_slice(&parse_list(probe).unwrap()).unwrap();
        let a = v.as_array().unwrap();
        assert_eq!(a.len(), 2, "{v}");
        assert_eq!(a[0]["s"], 1);
        assert_eq!(a[0]["title"], "Forzados");
        assert_eq!(a[0]["forced"], true);
        assert_eq!(a[1]["s"], 2);
        assert_eq!(a[1]["lang"], "eng");
    }

    #[test]
    fn no_subtitles_is_an_empty_list_not_nothing() {
        assert_eq!(parse_list(br#"{"streams":[]}"#).unwrap(), b"[]");
        assert_eq!(parse_list(br#"{}"#).unwrap(), b"[]");
    }

    #[test]
    fn picture_codecs_are_not_text() {
        for c in [
            "hdmv_pgs_subtitle",
            "dvd_subtitle",
            "dvb_subtitle",
            "xsub",
            "",
        ] {
            assert!(!is_text(c), "{c}");
        }
        assert!(is_text("subrip") && is_text("ass") && is_text("mov_text"));
    }
}
