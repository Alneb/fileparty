//! Media tags (`e2ts`) from `ffprobe -of json`, normalised to upstream's tag names so the UIs
//! and saved searches keep working: `.dur .q .aq .vq .hz .fps .resw .resh res ac vc fmt chs
//! pixfmt` from the streams, `artist title album circle .tn genre tdate .bpm key comment` from the
//! container/stream tags (first match in upstream's preference order wins).
//!
//! Not ported: the Camelot ("rekobo") rewrite of `key`, and mutagen; ffprobe reads everything.

use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::time::Duration;

use fp_sandbox::{FFMPEG_INPUT, RunError, Sandbox};

use rusqlite::types::{ToSqlOutput, ValueRef};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum TagValue {
    Int(i64),
    Real(f64),
    Text(String),
}

impl TagValue {
    pub fn from_sql(v: ValueRef<'_>) -> Option<TagValue> {
        match v {
            ValueRef::Integer(i) => Some(TagValue::Int(i)),
            ValueRef::Real(f) => Some(TagValue::Real(f)),
            ValueRef::Text(t) => Some(TagValue::Text(String::from_utf8_lossy(t).into_owned())),
            ValueRef::Null | ValueRef::Blob(_) => None,
        }
    }

    /// Numbers stay numbers (so `.dur > 300` compares numerically); the rest is text.
    fn parse(s: &str) -> TagValue {
        if let Ok(i) = s.parse::<i64>() {
            TagValue::Int(i)
        } else if let Ok(f) = s
            .parse::<f64>()
            .map_err(|_| ())
            .and_then(|f| if f.is_finite() { Ok(f) } else { Err(()) })
        {
            TagValue::Real(f)
        } else {
            TagValue::Text(s.to_owned())
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            TagValue::Int(i) => Some(*i as f64),
            TagValue::Real(f) => Some(*f),
            TagValue::Text(_) => None,
        }
    }
}

impl rusqlite::ToSql for TagValue {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(match self {
            TagValue::Int(i) => ToSqlOutput::from(*i),
            TagValue::Real(f) => ToSqlOutput::from(*f),
            TagValue::Text(s) => ToSqlOutput::from(s.as_str()),
        })
    }
}

/// upstream's tag map: normalised name → raw names, most preferred first.
const TAGMAP: &[(&str, &[&str])] = &[
    (
        "album",
        &["album", "talb", "\u{a9}alb", "original-album", "toal"],
    ),
    (
        "artist",
        &[
            "artist",
            "tpe1",
            "\u{a9}art",
            "composer",
            "performer",
            "arranger",
            "\u{a9}wrt",
            "tcom",
            "tpe3",
            "original-artist",
            "tope",
        ],
    ),
    ("title", &["title", "tit2", "\u{a9}nam"]),
    (
        "circle",
        &["album-artist", "tpe2", "aart", "organization", "band"],
    ),
    (".tn", &["tracknumber", "trck", "trkn", "track"]),
    ("genre", &["genre", "tcon", "\u{a9}gen"]),
    (
        "tdate",
        &[
            "original-release-date",
            "release-date",
            "date",
            "tdrc",
            "\u{a9}day",
            "original-date",
            "original-year",
            "tyer",
            "tdor",
            "tory",
            "year",
            "creation-time",
        ],
    ),
    (".bpm", &["bpm", "tbpm", "tmpo", "tbp"]),
    ("key", &["initial-key", "tkey", "key"]),
    (
        "comment",
        &["comment", "comm", "\u{a9}cmt", "comments", "description"],
    ),
];

/// Raw tag name (lowercase) → (normalised name, preference). Names with `-` also match their
/// ` `, `_` and joined spellings, as upstream.
fn raw_map() -> &'static HashMap<String, (&'static str, usize)> {
    static M: std::sync::OnceLock<HashMap<String, (&'static str, usize)>> =
        std::sync::OnceLock::new();
    M.get_or_init(|| {
        let mut m = HashMap::new();
        for (norm, raws) in TAGMAP {
            let mut n = 0;
            for raw in *raws {
                let variants: Vec<String> = if raw.contains('-') {
                    vec![
                        raw.replace('-', " "),
                        raw.replace('-', "_"),
                        raw.replace('-', ""),
                    ]
                } else {
                    vec![(*raw).to_owned()]
                };
                for v in variants {
                    m.entry(v).or_insert((*norm, n));
                    n += 1;
                }
            }
        }
        m
    })
}

/// Files worth probing: audio and video by extension.
pub fn is_media(name: &str) -> bool {
    mime_guess::from_path(name)
        .first()
        .is_some_and(|m| matches!(m.type_().as_str(), "audio" | "video"))
}

fn is_audio(name: &str) -> bool {
    mime_guess::from_path(name)
        .first()
        .is_some_and(|m| m.type_() == "audio")
}

/// Normalise ffprobe's JSON (`-show_format -show_streams -of json`). `name` decides whether a
/// video stream is cover art of an audio file.
pub fn parse_ffprobe(json: &str, name: &str) -> Vec<(String, TagValue)> {
    let Ok(v) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let empty = Vec::new();
    let streams = v.get("streams").and_then(Value::as_array).unwrap_or(&empty);
    let fmt = v.get("format").cloned().unwrap_or(Value::Null);
    let audio_file = is_audio(name);
    let s = |o: &Value, k: &str| -> Option<String> {
        match o.get(k)? {
            Value::String(s) if s != "N/A" && !s.is_empty() => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    };

    let mut out: HashMap<String, TagValue> = HashMap::new();
    let put = |out: &mut HashMap<String, TagValue>, k: &str, raw: Option<String>| {
        let Some(raw) = raw else { return };
        let val = TagValue::parse(&raw);
        if k.starts_with('.') {
            // numeric keys keep the largest value across streams (upstream)
            if let (Some(new), Some(old)) = (val.as_f64(), out.get(k).and_then(TagValue::as_f64))
                && new <= old
            {
                return;
            }
        }
        out.insert(k.to_owned(), val);
    };

    put(&mut out, ".dur", s(&fmt, "duration"));
    put(&mut out, ".q", s(&fmt, "bit_rate"));
    put(
        &mut out,
        "fmt",
        s(&fmt, "format_name").map(|f| f.split(',').next().unwrap_or("").to_owned()),
    );

    let mut seen_audio = false;
    let mut seen_video = false;
    for st in streams {
        match st.get("codec_type").and_then(Value::as_str) {
            Some("audio") if !seen_audio => {
                seen_audio = true;
                put(&mut out, "ac", s(st, "codec_name"));
                put(&mut out, "chs", s(st, "channel_layout"));
                put(&mut out, ".hz", s(st, "sample_rate"));
                put(&mut out, ".aq", s(st, "bit_rate"));
                put(
                    &mut out,
                    ".bps",
                    s(st, "bits_per_sample").filter(|b| b != "0"),
                );
                put(&mut out, ".bprs", s(st, "bits_per_raw_sample"));
                put(&mut out, ".dur", s(st, "duration"));
            }
            Some("video") if !seen_video => {
                let cover = st
                    .pointer("/disposition/attached_pic")
                    .and_then(Value::as_i64)
                    == Some(1);
                if cover || audio_file {
                    continue;
                }
                seen_video = true;
                put(&mut out, "vc", s(st, "codec_name"));
                put(&mut out, "pixfmt", s(st, "pix_fmt"));
                put(&mut out, ".fps", s(st, "r_frame_rate").map(|r| fps(&r)));
                put(&mut out, ".vq", s(st, "bit_rate"));
                put(&mut out, ".resw", s(st, "width"));
                put(&mut out, ".resh", s(st, "height"));
                put(&mut out, ".dur", s(st, "duration"));
            }
            _ => {}
        }
    }
    if matches!(out.get("vc"), Some(TagValue::Text(t)) if t == "ansi") {
        return Vec::new(); // ffprobe "decoded" a text file
    }
    // bit rates in kbit/s, integers
    for k in [".q", ".vq", ".aq"] {
        if let Some(f) = out.get(k).and_then(TagValue::as_f64) {
            out.insert(k.into(), TagValue::Int((f / 1000.0) as i64));
        }
    }
    for k in [".resw", ".resh"] {
        if let Some(f) = out.get(k).and_then(TagValue::as_f64) {
            out.insert(k.into(), TagValue::Int(f as i64));
        }
    }
    let still =
        matches!(out.get("fmt"), Some(TagValue::Text(f)) if f == "image2" || f == "png_pipe");
    match out.get(".fps").and_then(TagValue::as_f64) {
        Some(f) if f < 1000.0 && !still => {
            out.insert(".fps".into(), TagValue::Real((f * 1000.0).round() / 1000.0));
        }
        _ => {
            out.remove(".fps");
        }
    }
    if out
        .get(".dur")
        .and_then(TagValue::as_f64)
        .is_some_and(|d| d < 0.1)
    {
        out.remove(".dur");
        out.remove(".q");
    }
    if let (Some(w), Some(h)) = (out.get(".resw"), out.get(".resh")) {
        let res = format!("{}x{}", fmt_num(w), fmt_num(h));
        out.insert("res".into(), TagValue::Text(res));
    }

    // container/stream metadata, first preference wins
    let mut best: HashMap<&'static str, (usize, String)> = HashMap::new();
    let tag_objs = std::iter::once(&fmt).chain(streams.iter());
    for o in tag_objs {
        let Some(t) = o.get("tags").and_then(Value::as_object) else {
            continue;
        };
        for (k, v) in t {
            let Some(v) = v.as_str().map(str::trim).filter(|v| !v.is_empty()) else {
                continue;
            };
            let k = k.to_lowercase();
            let k = k.split("::").next().unwrap_or("").trim();
            if let Some(&(norm, pref)) = raw_map().get(k)
                && best.get(norm).is_none_or(|(p, _)| pref < *p)
            {
                best.insert(norm, (pref, v.to_owned()));
            }
        }
    }
    for (norm, (_, v)) in best {
        let val = if norm.starts_with('.') {
            // "3/12" → 3, "007" → 7
            let n = v
                .split('/')
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches('0');
            TagValue::parse(if n.is_empty() { "0" } else { n })
        } else {
            TagValue::Text(v)
        };
        out.insert(norm.to_owned(), val);
    }

    let mut v: Vec<_> = out.into_iter().collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

fn fps(r: &str) -> String {
    match r.split_once('/') {
        Some((a, b)) => match (a.parse::<f64>(), b.parse::<f64>()) {
            (Ok(a), Ok(b)) if b != 0.0 => (a / b).to_string(),
            _ => "9001".into(),
        },
        None => r.to_owned(),
    }
}

fn fmt_num(v: &TagValue) -> String {
    match v {
        TagValue::Int(i) => i.to_string(),
        TagValue::Real(f) => (*f as i64).to_string(),
        TagValue::Text(t) => t.clone(),
    }
}

/// Most ffprobe may print about one file (tags of a sane file are a few KiB).
const MAX_PROBE_OUT: u64 = 4 << 20;

/// ffprobe and the sandbox it runs in, found once when the indexer starts.
///
/// ffprobe parses every uploaded audio/video file, so it is confined exactly like the
/// thumbnailer's tools (docs/SECURITY.md §45): the open file as stdin read through `fd:` only
/// (a manifest posing as media cannot open other files or URLs), bubblewrap when it works here,
/// rlimits and an empty environment always.
#[derive(Debug, Clone)]
pub(crate) struct Prober {
    ffprobe: PathBuf,
    sandbox: Sandbox,
}

impl Prober {
    /// `None` when ffprobe is not installed (media tags are then not read).
    pub(crate) fn detect() -> Option<Prober> {
        let ffprobe = fp_sandbox::which("ffprobe")?;
        let sandbox = Sandbox::probe(Some(&ffprobe));
        tracing::info!(
            "index: media tags through ffprobe, sandbox: {}",
            sandbox.name()
        );
        Some(Prober { ffprobe, sandbox })
    }

    /// The tags of `file` (opened beneath the volume root), with a time limit. The child
    /// inherits the calling thread's nice and I/O priority. A file ffprobe cannot read has no
    /// tags; only a timeout or a failure to start ffprobe is an error.
    pub(crate) fn probe(
        &self,
        file: File,
        name: &str,
        timeout: Duration,
    ) -> Result<Vec<(String, TagValue)>, RunError> {
        let mut args = vec![
            "-v",
            "error",
            "-hide_banner",
            "-of",
            "json",
            "-show_format",
            "-show_streams",
        ];
        args.extend(FFMPEG_INPUT);
        match self
            .sandbox
            .run(&self.ffprobe, &args, file, timeout, MAX_PROBE_OUT)
        {
            Ok(out) => Ok(parse_ffprobe(&String::from_utf8_lossy(&out), name)),
            // not media after all, damaged, or chattier than any sane file: no tags
            Err(RunError::Failed(_) | RunError::TooLarge) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }
}
