//! Audio transcoding for the players (`?th=opus|owa|caf|mp3|flac|wav`, upstream's `acode`):
//! a file's first audio stream (an audio file, or a video's soundtrack) re-encoded for a
//! browser that cannot play the original. Same sandbox as the thumbnails; the result is cached
//! beside them (`<hist>/ac/…`) and served with byte ranges, so players can seek.
//!
//! Each format's encoder and muxer are probed once, by encoding a tenth of a second of silence:
//! a build without libopus, or one whose CAF muxer cannot hold opus (ffmpeg 8.1 here), answers
//! the formats it lacks with mp3 (caf, owa) or not at all.
//!
//! Output goes to a file we open ([`Sandbox::run_to`]) instead of a pipe: WebM's cues, an MP3's
//! Xing frame and FLAC's sample count are written by seeking back, and without them browsers
//! show no duration and cannot seek.

use std::fs::File;
use std::path::Path;
use std::sync::OnceLock;

use fp_config::{Acode, Mp3Quality};
use fp_sandbox::{FFMPEG_INPUT, Sandbox, Tools};

use crate::ThumbError;

/// Largest transcode kept (a WAV of an audiobook would fill the disk otherwise).
pub const MAX_OUT: u64 = 4 << 30;

/// What a player asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioFmt {
    /// Opus in Ogg.
    Opus,
    /// Opus in WebM ("opus-weba", iOS 18+).
    Owa,
    /// Opus in CAF (iOS 12–17).
    Caf,
    Mp3,
    Flac,
    Wav,
}

const ALL: [AudioFmt; 6] = [
    AudioFmt::Opus,
    AudioFmt::Owa,
    AudioFmt::Caf,
    AudioFmt::Mp3,
    AudioFmt::Flac,
    AudioFmt::Wav,
];

impl AudioFmt {
    /// The `?th=` value; `None` = not an audio format (a picture spec, or unknown).
    pub fn parse(s: &str) -> Option<AudioFmt> {
        Some(match s {
            "opus" => AudioFmt::Opus,
            "owa" => AudioFmt::Owa,
            "caf" => AudioFmt::Caf,
            "mp3" => AudioFmt::Mp3,
            "flac" => AudioFmt::Flac,
            "wav" => AudioFmt::Wav,
            _ => return None,
        })
    }

    pub fn extension(self) -> &'static str {
        match self {
            AudioFmt::Opus => "opus",
            AudioFmt::Owa => "owa",
            AudioFmt::Caf => "caf",
            AudioFmt::Mp3 => "mp3",
            AudioFmt::Flac => "flac",
            AudioFmt::Wav => "wav",
        }
    }

    /// Upstream's types (`util.py` MIMES).
    pub fn mime(self) -> &'static str {
        match self {
            AudioFmt::Opus => "audio/ogg; codecs=opus",
            AudioFmt::Owa => "audio/webm; codecs=opus",
            AudioFmt::Caf => "audio/x-caf",
            AudioFmt::Mp3 => "audio/mpeg",
            AudioFmt::Flac => "audio/flac",
            AudioFmt::Wav => "audio/wav",
        }
    }

    /// ffmpeg's muxer.
    fn muxer(self) -> &'static str {
        match self {
            AudioFmt::Opus => "opus",
            AudioFmt::Owa => "webm",
            AudioFmt::Caf => "caf",
            AudioFmt::Mp3 => "mp3",
            AudioFmt::Flac => "flac",
            AudioFmt::Wav => "wav",
        }
    }

    fn uses_opus(self) -> bool {
        matches!(self, AudioFmt::Opus | AudioFmt::Owa | AudioFmt::Caf)
    }
}

/// Which formats this server's ffmpeg can write (probed once, lazily).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Encoders([bool; 6]);

impl Encoders {
    pub fn has(&self, f: AudioFmt) -> bool {
        self.0[f as usize]
    }

    fn probe(sandbox: &Sandbox, tools: &Tools) -> Encoders {
        let mut e = Encoders::default();
        let Some(ff) = tools.ffmpeg.as_deref() else {
            return e;
        };
        for f in ALL {
            e.0[f as usize] = probe_one(sandbox, ff, f);
        }
        let list = |want: bool| {
            ALL.iter()
                .filter(|f| e.has(**f) == want)
                .map(|f| f.extension())
                .collect::<Vec<_>>()
                .join(" ")
        };
        tracing::info!(
            "audio transcoding: can write [{}], cannot [{}]",
            list(true),
            list(false)
        );
        e
    }
}

/// Encode 0.1 s of silence to `f` the way a real request would (output to a file).
fn probe_one(sandbox: &Sandbox, ff: &Path, f: AudioFmt) -> bool {
    let (Ok(null), Ok(out)) = (File::open("/dev/null"), tempfile::tempfile()) else {
        return false;
    };
    let mut args: Vec<String> = [
        "-nostdin",
        "-v",
        "error",
        "-hide_banner",
        "-f",
        "lavfi",
        "-i",
        "anullsrc=r=48000:cl=stereo",
        "-t",
        "0.1",
    ]
    .map(str::to_owned)
    .into();
    args.extend(codec_args(f, &Acode::default(), None, 2));
    args.extend(output_args(f));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let timeout = std::time::Duration::from_secs(20);
    match sandbox.run_to(ff, &args, null, &out, timeout, 1 << 20) {
        Ok(n) => n > 0,
        Err(e) => {
            tracing::debug!("audio transcoding to {}: {e}", f.extension());
            false
        }
    }
}

/// The format actually made for a request: caf/owa fall back to mp3 when turned off or not
/// available (upstream's `no-caf` / `no-owa`); `None` = this server does not make it.
pub fn choose(want: AudioFmt, cfg: &Acode, enc: &Encoders) -> Option<AudioFmt> {
    if !cfg.enabled {
        return None;
    }
    let allowed = |f: AudioFmt| {
        enc.has(f)
            && match f {
                AudioFmt::Opus | AudioFmt::Owa | AudioFmt::Caf => {
                    cfg.opus_kbps > 0
                        && match f {
                            AudioFmt::Caf => cfg.caf,
                            AudioFmt::Owa => cfg.owa,
                            _ => true,
                        }
                }
                AudioFmt::Mp3 => cfg.mp3 != Mp3Quality::Off,
                AudioFmt::Flac => cfg.flac,
                AudioFmt::Wav => cfg.wav,
            }
    };
    if allowed(want) {
        Some(want)
    } else if matches!(want, AudioFmt::Caf | AudioFmt::Owa) && allowed(AudioFmt::Mp3) {
        Some(AudioFmt::Mp3)
    } else {
        None
    }
}

/// The settings a cached transcode depends on (part of its cache key).
pub(crate) fn quality_key(f: AudioFmt, cfg: &Acode) -> String {
    match f {
        _ if f.uses_opus() => format!("o{}", cfg.opus_kbps),
        AudioFmt::Mp3 => format!("{:?}", cfg.mp3),
        _ => String::new(),
    }
}

/// The lazily probed encoder set of a [`crate::Settings`].
#[derive(Debug, Clone, Default)]
pub(crate) struct Probed(OnceLock<Encoders>);

impl Probed {
    pub(crate) fn get(&self, sandbox: &Sandbox, tools: &Tools) -> Encoders {
        *self.0.get_or_init(|| Encoders::probe(sandbox, tools))
    }
}

/// What ffprobe says about the input's first audio stream.
#[derive(Debug, Default)]
struct Source {
    codec: String,
    channels: u32,
    /// Bits per sample of a lossless source (0 = unknown or lossy).
    bits: u32,
    sample_fmt: String,
    duration: Option<f64>,
    /// Tags of 1 KiB or more (lyrics, embedded logs): blanked, as upstream's `big_tags`.
    big_tags: Vec<String>,
}

fn probe_source(
    file: &File,
    sandbox: &Sandbox,
    tools: &Tools,
    timeout: std::time::Duration,
) -> Result<Source, ThumbError> {
    let probe = tools.ffprobe.as_deref().ok_or(ThumbError::Unsupported)?;
    let mut args = vec![
        "-v",
        "error",
        "-select_streams",
        "a:0",
        "-show_entries",
        "stream=codec_name,channels,bits_per_raw_sample,bits_per_sample,sample_fmt:format=duration:format_tags",
        "-of",
        "json",
    ];
    args.extend(FFMPEG_INPUT);
    let out = sandbox.run(probe, &args, file.try_clone()?, timeout, 4 << 20)?;
    let j: serde_json::Value =
        serde_json::from_slice(&out).map_err(|e| ThumbError::Decode(format!("ffprobe: {e}")))?;
    let Some(s) = j["streams"].get(0) else {
        return Err(ThumbError::Decode("no audio stream".into()));
    };
    let num = |v: &serde_json::Value| -> u32 {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            .unwrap_or(0) as u32
    };
    let raw = num(&s["bits_per_raw_sample"]);
    Ok(Source {
        codec: s["codec_name"].as_str().unwrap_or("").to_owned(),
        channels: num(&s["channels"]),
        bits: if raw > 0 {
            raw
        } else {
            num(&s["bits_per_sample"])
        },
        sample_fmt: s["sample_fmt"].as_str().unwrap_or("").to_owned(),
        duration: j["format"]["duration"]
            .as_str()
            .and_then(|d| d.parse().ok())
            .filter(|d: &f64| d.is_finite() && *d > 0.0),
        big_tags: j["format"]["tags"]
            .as_object()
            .map(|t| {
                t.iter()
                    .filter(|(_, v)| v.as_str().is_some_and(|v| v.chars().count() >= 1024))
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// Encoder options for `f` (`src`: the probed input; `None` while probing the encoders).
fn codec_args(f: AudioFmt, cfg: &Acode, src: Option<&Source>, channels: u32) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    let kbps = format!("{}k", cfg.opus_kbps.max(6));
    match f {
        AudioFmt::Opus | AudioFmt::Owa | AudioFmt::Caf => {
            let ac = if channels == 1 { "1" } else { "2" };
            // already opus: copied, not re-encoded (upstream)
            if src.is_some_and(|s| s.codec == "opus") && f != AudioFmt::Caf {
                s(&["-ac", ac, "-c:a", "copy"])
            } else {
                // CAF is always stereo upstream (iOS)
                let ac = if f == AudioFmt::Caf { "2" } else { ac };
                s(&["-ac", ac, "-c:a", "libopus", "-b:a", &kbps])
            }
        }
        AudioFmt::Mp3 => {
            // the most conservative output: whoever cannot play opus is picky
            let mut a = s(&["-ar", "44100", "-ac", "2", "-c:a", "libmp3lame"]);
            match cfg.mp3 {
                Mp3Quality::Vbr(q) => a.extend(s(&["-q:a", &q.to_string()])),
                Mp3Quality::Cbr(k) => a.extend(s(&["-b:a", &format!("{k}k")])),
                // probing with the format off still checks the encoder
                Mp3Quality::Off => a.extend(s(&["-q:a", "2"])),
            }
            a
        }
        AudioFmt::Flac => s(&["-c:a", "flac"]),
        AudioFmt::Wav => {
            let bits = src.map_or(16, |s| match s.bits {
                1..=16 => 16,
                17..=24 => 24,
                25.. => 32,
                // lossy sources decode to float: 24 bits keep all of it
                0 if s.sample_fmt.starts_with("s16") || s.sample_fmt == "u8" => 16,
                0 => 24,
            });
            s(&["-c:a", &format!("pcm_s{bits}le")])
        }
    }
}

/// The muxer and the output: stdout as a seekable file (`-fd 1 fd:`).
fn output_args(f: AudioFmt) -> Vec<String> {
    ["-f", f.muxer(), "-fd", "1", "fd:"]
        .map(str::to_owned)
        .into()
}

/// Transcode `file` to `f` into `out` (truncated first). The caller decided `f` with [`choose`].
pub(crate) fn transcode(
    file: &File,
    f: AudioFmt,
    cfg: &Acode,
    sandbox: &Sandbox,
    tools: &Tools,
    out: &File,
) -> Result<u64, ThumbError> {
    let ff = tools.ffmpeg.as_deref().ok_or(ThumbError::Unsupported)?;
    let src = probe_source(file, sandbox, tools, cfg.timeout / 2)?;
    let mut args: Vec<String> = ["-nostdin", "-v", "error", "-hide_banner"]
        .map(str::to_owned)
        .into();
    args.extend(FFMPEG_INPUT.map(str::to_owned));
    // iOS refuses to play "insufficiently complex" short files (upstream: under ~6.3 s of
    // opus in CAF); inaudible pink noise mixed in for 7 s fixes it
    let noise = f == AudioFmt::Caf && src.duration.is_none_or(|d| d < 20.0);
    if noise {
        args.extend(
            [
                "-filter_complex",
                "anoisesrc=a=0.001:d=7:c=pink,asplit[l][r];[l][r]amerge[s];[0:a:0][s]amix",
            ]
            .map(str::to_owned),
        );
    } else {
        args.extend(["-map", "0:a:0"].map(str::to_owned));
    }
    // tags: kept for opus and mp3 (minus the huge ones), dropped where upstream drops them
    match f {
        AudioFmt::Opus | AudioFmt::Mp3 => {
            for k in &src.big_tags {
                args.extend(["-metadata".to_owned(), format!("{k}=")]);
            }
        }
        AudioFmt::Owa | AudioFmt::Caf => args.extend(["-map_metadata", "-1"].map(str::to_owned)),
        AudioFmt::Flac | AudioFmt::Wav => {}
    }
    args.extend(codec_args(f, cfg, Some(&src), src.channels));
    args.extend(output_args(f));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    Ok(sandbox.run_to(ff, &args, file.try_clone()?, out, cfg.timeout, MAX_OUT)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Encoders {
        Encoders([true; 6])
    }

    #[test]
    fn parse_and_names() {
        for f in ALL {
            assert_eq!(AudioFmt::parse(f.extension()), Some(f));
        }
        assert_eq!(AudioFmt::parse("w"), None);
        assert_eq!(AudioFmt::Owa.mime(), "audio/webm; codecs=opus");
    }

    #[test]
    fn choose_follows_config_and_encoders() {
        let cfg = Acode::default();
        assert_eq!(choose(AudioFmt::Opus, &cfg, &all()), Some(AudioFmt::Opus));
        assert_eq!(choose(AudioFmt::Flac, &cfg, &all()), None, "flac is opt-in");
        assert_eq!(choose(AudioFmt::Wav, &cfg, &all()), None, "wav is opt-in");
        let mut no_caf = all();
        no_caf.0[AudioFmt::Caf as usize] = false;
        assert_eq!(choose(AudioFmt::Caf, &cfg, &no_caf), Some(AudioFmt::Mp3));
        let off = Acode {
            owa: false,
            ..Acode::default()
        };
        assert_eq!(choose(AudioFmt::Owa, &off, &all()), Some(AudioFmt::Mp3));
        let mp3_off = Acode {
            owa: false,
            mp3: Mp3Quality::Off,
            ..Acode::default()
        };
        assert_eq!(choose(AudioFmt::Owa, &mp3_off, &all()), None);
        let disabled = Acode {
            enabled: false,
            ..Acode::default()
        };
        assert_eq!(choose(AudioFmt::Opus, &disabled, &all()), None);
        let no_opus = Acode {
            opus_kbps: 0,
            ..Acode::default()
        };
        assert_eq!(choose(AudioFmt::Opus, &no_opus, &all()), None);
        assert_eq!(choose(AudioFmt::Mp3, &no_opus, &all()), Some(AudioFmt::Mp3));
    }

    #[test]
    fn wav_depth_from_the_source() {
        let src = |bits, fmt: &str| Source {
            bits,
            sample_fmt: fmt.into(),
            ..Source::default()
        };
        let cfg = Acode::default();
        let codec = |s: &Source| codec_args(AudioFmt::Wav, &cfg, Some(s), 2)[1].clone();
        assert_eq!(codec(&src(16, "s16")), "pcm_s16le");
        assert_eq!(codec(&src(24, "s32")), "pcm_s24le");
        assert_eq!(codec(&src(0, "fltp")), "pcm_s24le");
        assert_eq!(codec(&src(0, "s16p")), "pcm_s16le");
    }
}
