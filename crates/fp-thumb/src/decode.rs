//! Turning a file into pixels. In-process decoders are pure Rust (memory-safe) and run with
//! allocation limits; the rest goes through [`crate::sandbox`].

use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

use fp_sandbox::{FFMPEG_INPUT, Sandbox, Tools};

/// Most a tool may print (a scaled PNG frame is far smaller).
const MAX_OUT: u64 = 64 << 20;
use crate::{Kind, ThumbError, office};
use fp_config::Spectro;

/// Largest picture decoded in-process (pixels): a 200 MP panorama is 800 MB of RGBA.
pub const MAX_PIXELS: u64 = 200_000_000;
/// JPEG XL decodes to f32 internally (16 bytes per pixel): a lower cap.
const MAX_JXL_PIXELS: u64 = 64_000_000;
const MAX_SVG_BYTES: u64 = 16 << 20;

/// What a decode needs besides the file.
pub struct Env<'a> {
    pub sandbox: &'a Sandbox,
    pub tools: &'a Tools,
    pub timeout: Duration,
    /// The longer side the picture is wanted at (external tools pre-scale to it).
    pub want: u32,
    pub office: Option<&'a office::Render>,
    /// The file's extension, lowercase (Euro-Office needs it).
    pub ext: &'a str,
    /// What a song's picture is, and the box it is drawn for.
    pub audio: AudioPic,
}

/// A song's thumbnail: its embedded cover, or a spectrogram (upstream `th_spec_p`).
#[derive(Debug, Clone, Copy)]
pub struct AudioPic {
    pub spectro: Spectro,
    /// Logarithmic frequency axis (`th_spec_fl`).
    pub log: bool,
    /// The thumbnail box (scale included): the spectrogram is drawn at twice it, same shape,
    /// so a crop to the box loses nothing.
    pub size: (u32, u32),
}

/// Most of a song a spectrogram looks at: showspectrumpic keeps the whole input in memory
/// (ffmpeg ticket 10797; upstream also stops at 900 s).
const SPECTRO_MAX_S: &str = "900";
/// The waveform for the player's seek bar: upstream's size and filter chain (a compander so
/// quiet passages still show, a sharpening pass). Resampled to 8 kHz first: an amplitude
/// envelope 2048 pixels wide needs no more, and memory stays ~64 KB per second of audio.
const WAVE_FILTER: &str = "[0:a:0]aresample=8000,\
compand=.3|.3:1|1:-90/-60|-60/-40|-40/-30|-20/-20:6:0:-90:0.2,volume=2,\
showwavespic=s=2048x64:colors=white,\
convolution=1 1 1 1 1 1 1 1 1:1 1 1 1 1 1 1 1 1:1 1 1 1 1 1 1 1 1:1 -1 1 -1 5 -1 1 -1 1[o]";

pub fn decode(kind: Kind, file: File, env: &Env) -> Result<DynamicImage, ThumbError> {
    match kind {
        Kind::Raster(fmt) => raster(BufReader::new(file), fmt),
        Kind::Jxl => jxl(BufReader::new(file)),
        Kind::Svg => svg(file, env.want),
        Kind::MediaImage => ffmpeg_frame(file, env, None),
        Kind::Video => {
            let at = duration(&file, env).map(|d| d / 3.0).unwrap_or(0.0);
            ffmpeg_frame(file, env, Some(at))
        }
        Kind::Audio => audio_picture(file, env),
        Kind::Raw => raw(file, env),
        Kind::Pdf => pdf(file, env),
        Kind::Comic => comic(file),
        Kind::Office => office::thumbnail(file, env),
    }
}

fn limits() -> Limits {
    let mut l = Limits::default();
    l.max_image_width = Some(65_535);
    l.max_image_height = Some(65_535);
    l.max_alloc = Some(MAX_PIXELS * 4 + (64 << 20));
    l
}

/// Decode with the `image` crate, EXIF orientation applied.
pub fn raster<R: std::io::BufRead + Seek>(
    r: R,
    fmt: ImageFormat,
) -> Result<DynamicImage, ThumbError> {
    let mut reader = ImageReader::with_format(r, fmt);
    reader.limits(limits());
    let mut dec = reader.into_decoder().map_err(decode_err)?;
    let (w, h) = dec.dimensions();
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(ThumbError::TooLarge);
    }
    let orient = dec
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(dec).map_err(decode_err)?;
    img.apply_orientation(orient);
    Ok(img)
}

/// The first page by name: comics number their files. Never more than `PAGE_MAX` is unpacked.
fn comic(file: File) -> Result<DynamicImage, ThumbError> {
    const PAGE_MAX: u64 = 64 << 20;
    let mut z = zip::ZipArchive::new(BufReader::new(file)).map_err(decode_err)?;
    let mut first: Option<(String, usize)> = None;
    for i in 0..z.len() {
        let e = z.by_index_raw(i).map_err(decode_err)?;
        let Ok(name) = e.name() else { continue };
        let name = name.to_lowercase();
        let own = name.starts_with("__macosx/")
            || name.rsplit('/').next().is_some_and(|n| n.starts_with('.'));
        let picture = matches!(
            name.rsplit_once('.').and_then(|(_, e)| crate::kind_of(e)),
            Some(Kind::Raster(_))
        );
        if picture && !own && first.as_ref().is_none_or(|(f, _)| name < *f) {
            first = Some((name, i));
        }
    }
    let (_, i) = first.ok_or_else(|| ThumbError::Decode("no picture inside".into()))?;
    let page = z.by_index(i).map_err(decode_err)?;
    if page.size() > PAGE_MAX {
        return Err(ThumbError::TooLarge);
    }
    let mut data = Vec::new();
    page.take(PAGE_MAX).read_to_end(&mut data)?;
    bytes(&data)
}

/// Bytes of a known-small picture (an embedded preview, a tool's PNG), format sniffed.
pub fn bytes(data: &[u8]) -> Result<DynamicImage, ThumbError> {
    let fmt = image::guess_format(data).map_err(decode_err)?;
    raster(Cursor::new(data), fmt)
}

pub(crate) fn jxl<R: Read>(r: R) -> Result<DynamicImage, ThumbError> {
    let mut dec = jxl_oxide::integration::JxlDecoder::new(r).map_err(decode_err)?;
    let (w, h) = dec.dimensions();
    if u64::from(w) * u64::from(h) > MAX_JXL_PIXELS {
        return Err(ThumbError::TooLarge);
    }
    dec.set_limits(limits()).map_err(decode_err)?;
    DynamicImage::from_decoder(dec).map_err(decode_err)
}

/// System fonts, loaded once (SVG text).
fn fontdb() -> Arc<resvg::usvg::fontdb::Database> {
    static DB: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
    .clone()
}

fn svg(file: File, want: u32) -> Result<DynamicImage, ThumbError> {
    use resvg::{tiny_skia, usvg};
    let mut data = Vec::new();
    file.take(MAX_SVG_BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_SVG_BYTES {
        return Err(ThumbError::TooLarge);
    }
    let opt = usvg::Options {
        // `<image href="/etc/…">` would read server files into the picture: refused. Embedded
        // `data:` pictures still render.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _| None),
        },
        fontdb: fontdb(),
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_data(&data, &opt).map_err(decode_err)?;
    let size = tree.size();
    let k = want as f32 / size.width().max(size.height());
    let (w, h) = (
        (size.width() * k).round().max(1.0) as u32,
        (size.height() * k).round().max(1.0) as u32,
    );
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or(ThumbError::TooLarge)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(k, k),
        &mut pixmap.as_mut(),
    );
    image::RgbaImage::from_raw(w, h, pixmap.take_demultiplied())
        .map(DynamicImage::ImageRgba8)
        .ok_or_else(|| ThumbError::Decode("svg raster".into()))
}

/// Seconds, from ffprobe; `None` when unknown (a raw stream, a damaged header).
fn duration(file: &File, env: &Env) -> Option<f64> {
    let probe = env.tools.ffprobe.as_deref()?;
    let input = file.try_clone().ok()?;
    let mut args = vec![
        "-v",
        "error",
        "-show_entries",
        "format=duration",
        "-of",
        "csv=p=0",
    ];
    args.extend(FFMPEG_INPUT);
    let out = env
        .sandbox
        .run(probe, &args, input, env.timeout, 4096)
        .ok()?;
    let d: f64 = String::from_utf8_lossy(&out).trim().parse().ok()?;
    (d.is_finite() && d > 0.0).then_some(d)
}

/// One frame as PNG through ffmpeg, pre-scaled to fit `want`: the first video stream (a
/// still, an audio file's cover), at `seek` seconds when given.
fn ffmpeg_frame(file: File, env: &Env, seek: Option<f64>) -> Result<DynamicImage, ThumbError> {
    let ff = env.tools.ffmpeg.as_deref().ok_or(ThumbError::Unsupported)?;
    let ss = seek.map(|s| format!("{s:.1}"));
    let scale = format!(
        "scale={w}:{w}:force_original_aspect_ratio=decrease:flags=lanczos",
        w = env.want
    );
    let mut args: Vec<&str> = vec!["-nostdin", "-v", "error", "-hide_banner", "-threads", "2"];
    if let Some(ss) = &ss {
        args.extend(["-ss", ss]);
    }
    args.extend(FFMPEG_INPUT);
    args.extend([
        "-map",
        "0:v:0",
        "-vf",
        &scale,
        "-frames:v",
        "1",
        "-f",
        "image2pipe",
        "-c:v",
        "png",
        "-",
    ]);
    let png = env.sandbox.run(ff, &args, file, env.timeout, MAX_OUT)?;
    if png.is_empty() {
        return Err(ThumbError::Decode("no frame".into()));
    }
    bytes(&png)
}

/// A camera RAW file (`rawler`, pure Rust, in-process; upstream used libraw): the largest
/// preview the camera embedded when it is big enough for the box (fast, and the camera's own
/// rendering), else the sensor data developed. The camera's orientation is applied.
fn raw(file: File, env: &Env) -> Result<DynamicImage, ThumbError> {
    use rawler::decoders::RawDecodeParams;
    use std::os::fd::AsRawFd;
    // the already-opened file (its containment checked), mapped through its descriptor
    let src = rawler::rawsource::RawSource::new(std::path::Path::new(&format!(
        "/proc/self/fd/{}",
        file.as_raw_fd()
    )))?;
    let dec = rawler::get_decoder(&src).map_err(decode_err)?;
    let params = RawDecodeParams::default();
    let big_enough = |i: &DynamicImage| i.width().max(i.height()) >= env.want / 2;
    let preview = match dec.preview_image(&src, &params) {
        Ok(Some(p)) if big_enough(&p) => Some(p),
        _ => match dec.full_image(&src, &params) {
            Ok(Some(p)) if big_enough(&p) => Some(p),
            _ => None,
        },
    };
    let mut img = match preview {
        Some(p) => p,
        None => {
            let dims = dec.raw_image(&src, &params, true).map_err(decode_err)?;
            if (dims.width as u64) * (dims.height as u64) > MAX_PIXELS {
                return Err(ThumbError::TooLarge);
            }
            let rawimg = dec.raw_image(&src, &params, false).map_err(decode_err)?;
            rawler::imgop::develop::RawDevelop::default()
                .develop_intermediate(&rawimg)
                .map_err(decode_err)?
                .to_dynamic_image()
                .ok_or_else(|| ThumbError::Decode("RAW develop".into()))?
        }
    };
    let orient = dec
        .raw_metadata(&src, &params)
        .ok()
        .and_then(|m| m.exif.orientation)
        .and_then(|o| u8::try_from(o).ok())
        .and_then(image::metadata::Orientation::from_exif);
    if let Some(o) = orient {
        img.apply_orientation(o);
    }
    Ok(img)
}

/// A song's picture per [`AudioPic::spectro`]: the cover (the first video stream, an attached
/// picture) or a spectrogram.
fn audio_picture(file: File, env: &Env) -> Result<DynamicImage, ThumbError> {
    let cover = match env.audio.spectro {
        Spectro::Never => true,
        Spectro::NoCover => has_picture(&file, env),
        Spectro::Always => false,
    };
    if cover {
        ffmpeg_frame(file, env, None)
    } else {
        spectrogram(file, env)
    }
}

/// Whether the file carries a picture stream (ffprobe).
fn has_picture(file: &File, env: &Env) -> bool {
    let (Some(probe), Ok(input)) = (env.tools.ffprobe.as_deref(), file.try_clone()) else {
        return false;
    };
    let mut args = vec![
        "-v",
        "error",
        "-select_streams",
        "v",
        "-show_entries",
        "stream=index",
        "-of",
        "csv=p=0",
    ];
    args.extend(FFMPEG_INPUT);
    env.sandbox
        .run(probe, &args, input, env.timeout, 4096)
        .is_ok_and(|out| !out.trim_ascii().is_empty())
}

/// The first audio stream as a spectrogram (no legend: a thumbnail has no room for axis text).
fn spectrogram(file: File, env: &Env) -> Result<DynamicImage, ThumbError> {
    let (w, h) = (env.audio.size.0 * 2, env.audio.size.1 * 2);
    let filter = format!(
        "[0:a:0]aresample=48000,showspectrumpic=s={w}x{h}:legend=0{}[o]",
        if env.audio.log { ":fscale=log" } else { "" }
    );
    tool_png(file, env, &["-t", SPECTRO_MAX_S], &filter)
}

/// The waveform picture of a song (`?th=p` on audio, upstream's seek-bar background): white
/// on transparent, 2048×64, the whole song.
pub fn waveform(file: File, env: &Env) -> Result<DynamicImage, ThumbError> {
    tool_png(file, env, &[], WAVE_FILTER)
}

/// ffmpeg with a filter graph ending in `[o]`, one PNG frame out.
fn tool_png(file: File, env: &Env, pre: &[&str], filter: &str) -> Result<DynamicImage, ThumbError> {
    let ff = env.tools.ffmpeg.as_deref().ok_or(ThumbError::Unsupported)?;
    let mut args: Vec<&str> = vec!["-nostdin", "-v", "error", "-hide_banner", "-threads", "2"];
    args.extend(pre);
    args.extend(FFMPEG_INPUT);
    args.extend([
        "-filter_complex",
        filter,
        "-map",
        "[o]",
        "-frames:v",
        "1",
        "-f",
        "image2pipe",
        "-c:v",
        "png",
        "-",
    ]);
    let png = env.sandbox.run(ff, &args, file, env.timeout, MAX_OUT)?;
    if png.is_empty() {
        return Err(ThumbError::Decode("no picture".into()));
    }
    bytes(&png)
}

fn pdf(file: File, env: &Env) -> Result<DynamicImage, ThumbError> {
    let tool = env
        .tools
        .pdftoppm
        .as_deref()
        .ok_or(ThumbError::Unsupported)?;
    let px = env.want.to_string();
    let args = [
        "-f",
        "1",
        "-l",
        "1",
        "-singlefile",
        "-png",
        "-scale-to",
        &px,
        // stdin, read through poppler's own stdin cache (seekable). Not `/dev/stdin`: that
        // re-resolves through /proc to the file's path, which Landlock does not allow.
        "-",
    ];
    let png = env.sandbox.run(tool, &args, file, env.timeout, MAX_OUT)?;
    bytes(&png)
}

fn decode_err(e: impl std::fmt::Display) -> ThumbError {
    ThumbError::Decode(e.to_string())
}
