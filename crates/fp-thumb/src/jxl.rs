//! JPEG XL output (`?th=x`, upstream's; off with `th-no-jxl`). No maintained pure-Rust lossy
//! JPEG XL encoder exists (jxl-oxide only decodes, zune-jpegxl is lossless only: larger than
//! WebP, pointless for thumbnails), so the picture is rendered in-process as usual, as PNG, and
//! ffmpeg's libjxl encodes it inside the sandbox. ffmpeg only ever sees our own PNG, never the
//! user's file. Whether this ffmpeg has libjxl is probed once, by a real encode.

use std::io::{Seek, Write};
use std::sync::OnceLock;
use std::time::Duration;

use fp_sandbox::{FFMPEG_INPUT, Sandbox, Tools};

use crate::ThumbError;

/// The most an encoded thumbnail may be (a 960×768 3× picture is far below this).
const MAX_OUT: u64 = 16 << 20;

/// Whether `?th=x` is answered: allowed by the config, and this ffmpeg can write JPEG XL.
#[derive(Debug, Clone)]
pub(crate) struct Jxl {
    pub(crate) allowed: bool,
    probed: OnceLock<bool>,
}

impl Default for Jxl {
    fn default() -> Self {
        Jxl {
            allowed: true,
            probed: OnceLock::new(),
        }
    }
}

impl Jxl {
    pub(crate) fn available(&self, sandbox: &Sandbox, tools: &Tools) -> bool {
        self.allowed
            && *self.probed.get_or_init(|| {
                let ok = probe(sandbox, tools);
                tracing::info!(
                    "JPEG XL thumbnails (?th=x): {}",
                    if ok {
                        "yes"
                    } else {
                        "no (ffmpeg without libjxl)"
                    }
                );
                ok
            })
    }
}

/// libjxl's distance for a quality on the WebP-like 10–90 scale (`th-qv`), by libjxl's own
/// quality→distance mapping (cjxl `-q`): 40 → 5.5, 90 → 1.0.
pub(crate) fn distance(quality: u8) -> f32 {
    let q = f32::from(quality.clamp(10, 90));
    if q >= 30.0 {
        0.1 + (100.0 - q) * 0.09
    } else {
        // libjxl's curve below 30 (JxlEncoderDistanceFromQuality)
        53.0 / 3000.0 * q * q - 23.0 / 20.0 * q + 25.0
    }
}

/// `png` (a rendered thumbnail) as JPEG XL.
pub(crate) fn encode(
    png: &[u8],
    quality: u8,
    sandbox: &Sandbox,
    tools: &Tools,
    timeout: Duration,
) -> Result<Vec<u8>, ThumbError> {
    let ff = tools.ffmpeg.as_deref().ok_or(ThumbError::Unsupported)?;
    let mut input = tempfile::tempfile()?;
    input.write_all(png)?;
    input.rewind()?;
    let d = format!("{:.2}", distance(quality));
    let mut args: Vec<&str> = vec![
        "-nostdin",
        "-v",
        "error",
        "-hide_banner",
        "-threads",
        "2",
        "-f",
        "png_pipe",
    ];
    args.extend(FFMPEG_INPUT);
    args.extend([
        "-c:v",
        "libjxl",
        "-distance",
        &d,
        "-effort",
        "5",
        "-f",
        "image2pipe",
        "-",
    ]);
    let out = sandbox.run(ff, &args, input, timeout, MAX_OUT)?;
    // a JPEG XL codestream starts FF 0A; the container form with its box signature
    if out.starts_with(&[0xff, 0x0a]) || out.starts_with(&[0, 0, 0, 0x0c, b'J', b'X', b'L', b' ']) {
        Ok(out)
    } else {
        Err(ThumbError::Decode("ffmpeg wrote no JPEG XL".into()))
    }
}

/// One real encode of a tiny picture.
fn probe(sandbox: &Sandbox, tools: &Tools) -> bool {
    let mut png = Vec::new();
    let px = image::RgbaImage::from_pixel(16, 16, image::Rgba([200, 30, 30, 255]));
    if px
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .is_err()
    {
        return false;
    }
    match encode(&png, 40, sandbox, tools, Duration::from_secs(20)) {
        Ok(_) => true,
        Err(e) => {
            tracing::debug!("JPEG XL probe: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn distances_follow_libjxl() {
        assert!((super::distance(40) - 5.5).abs() < 1e-4);
        assert!((super::distance(90) - 1.0).abs() < 1e-4);
        assert!(super::distance(10) > super::distance(29));
        assert!(super::distance(10) <= 25.0);
    }
}
