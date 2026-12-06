//! Pixels → the thumbnail: crop or fit into the box, never upscale, encode.

use fast_image_resize::{ResizeOptions, Resizer, images::Image as FirImage};
use image::{DynamicImage, ImageEncoder, RgbaImage};

use crate::{Fit, OutFmt, ThumbError};

/// The output size for an `iw`×`ih` picture in a `bw`×`bh` box, and the source crop
/// (left, top, width, height) it is taken from.
pub(crate) fn plan(iw: u32, ih: u32, bw: u32, bh: u32, fit: Fit) -> ((u32, u32), [f64; 4]) {
    let (fw, fh) = (f64::from(iw), f64::from(ih));
    match fit {
        Fit::Contain => {
            let k = (f64::from(bw) / fw).min(f64::from(bh) / fh).min(1.0);
            let out = (
                (fw * k).round().max(1.0) as u32,
                (fh * k).round().max(1.0) as u32,
            );
            (out, [0.0, 0.0, fw, fh])
        }
        Fit::Crop => {
            // Like upstream (PIL's ImageOps.fit to min(image, box)): a small picture is cropped
            // to the box's shape at its own size, never enlarged.
            let out = (iw.min(bw).max(1), ih.min(bh).max(1));
            let target = f64::from(out.0) / f64::from(out.1);
            let (cw, ch) = if fw / fh > target {
                (fh * target, fh)
            } else {
                (fw, fw / target)
            };
            (out, [(fw - cw) / 2.0, (fh - ch) / 2.0, cw, ch])
        }
    }
}

pub(crate) fn render(
    img: DynamicImage,
    (bw, bh): (u32, u32),
    fit: Fit,
    fmt: OutFmt,
    quality: u8,
) -> Result<Vec<u8>, ThumbError> {
    let src = img.into_rgba8();
    let ((ow, oh), [l, t, w, h]) = plan(src.width(), src.height(), bw, bh, fit);
    let mut dst = FirImage::new(ow, oh, fast_image_resize::PixelType::U8x4);
    let src_view = DynamicImage::ImageRgba8(src);
    Resizer::new()
        .resize(
            &src_view,
            &mut dst,
            &ResizeOptions::new().crop(l, t, w, h).use_alpha(true),
        )
        .map_err(|e| ThumbError::Decode(format!("resize: {e}")))?;
    let px = RgbaImage::from_raw(ow, oh, dst.into_vec())
        .ok_or_else(|| ThumbError::Decode("resize buffer".into()))?;
    encode(px, fmt, quality)
}

pub(crate) fn encode(px: RgbaImage, fmt: OutFmt, quality: u8) -> Result<Vec<u8>, ThumbError> {
    let opaque = px.pixels().all(|p| p.0[3] == 255);
    let (w, h) = px.dimensions();
    let mut out = Vec::new();
    let enc_err = |e: image::ImageError| ThumbError::Decode(format!("encode: {e}"));
    match fmt {
        OutFmt::Webp => {
            let mem = if opaque {
                let rgb = DynamicImage::ImageRgba8(px).into_rgb8();
                webp::Encoder::from_rgb(&rgb, w, h).encode(f32::from(quality))
            } else {
                webp::Encoder::from_rgba(&px, w, h).encode(f32::from(quality))
            };
            out.extend_from_slice(&mem);
        }
        OutFmt::Jpeg => {
            // No alpha in JPEG: transparent parts become white, not black.
            let rgb = flatten_white(px);
            // JPEG needs more quality than WebP for the same look (upstream maps it too).
            let q = (quality.saturating_add(35)).min(90);
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q)
                .write_image(&rgb, w, h, image::ExtendedColorType::Rgb8)
                .map_err(enc_err)?;
        }
        // JPEG XL: PNG here, encoded by ffmpeg afterwards (jxl.rs)
        OutFmt::Png | OutFmt::Jxl => {
            image::codecs::png::PngEncoder::new(&mut out)
                .write_image(&px, w, h, image::ExtendedColorType::Rgba8)
                .map_err(enc_err)?;
        }
    }
    Ok(out)
}

fn flatten_white(px: RgbaImage) -> image::RgbImage {
    let (w, h) = px.dimensions();
    let mut rgb = image::RgbImage::new(w, h);
    for (d, s) in rgb.pixels_mut().zip(px.pixels()) {
        let a = u16::from(s.0[3]);
        for c in 0..3 {
            d.0[c] = ((u16::from(s.0[c]) * a + 255 * (255 - a)) / 255) as u8;
        }
    }
    rgb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans() {
        // a 4000x3000 photo into 320x256: cropped to 5:4 around the centre
        let ((w, h), c) = plan(4000, 3000, 320, 256, Fit::Crop);
        assert_eq!((w, h), (320, 256));
        assert!((c[2] / c[3] - 1.25).abs() < 1e-9 && c[1] == 0.0 && c[0] > 0.0);
        // fitted instead: whole picture, 320 wide
        let ((w, h), c) = plan(4000, 3000, 320, 256, Fit::Contain);
        assert_eq!((w, h), (320, 240));
        assert_eq!(c, [0.0, 0.0, 4000.0, 3000.0]);
        // a tiny icon is never enlarged
        assert_eq!(plan(16, 16, 320, 256, Fit::Crop).0, (16, 16));
        assert_eq!(plan(16, 16, 320, 256, Fit::Contain).0, (16, 16));
        // a tall strip
        let ((w, h), c) = plan(100, 2000, 320, 256, Fit::Crop);
        assert_eq!((w, h), (100, 256));
        assert!((c[3] - 256.0).abs() < 1e-9);
    }
}
