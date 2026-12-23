//! What a client asks for (`?th=<spec>`) and what a file is made from (its [`Kind`]).

/// The encoded thumbnail format: the first character of `?th=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutFmt {
    Jpeg,
    Webp,
    Png,
    /// JPEG XL (`x`): rendered as PNG, encoded by ffmpeg's libjxl (jxl.rs).
    Jxl,
}

impl OutFmt {
    pub fn extension(self) -> &'static str {
        match self {
            OutFmt::Jpeg => "jpg",
            OutFmt::Webp => "webp",
            OutFmt::Png => "png",
            OutFmt::Jxl => "jxl",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            OutFmt::Jpeg => "image/jpeg",
            OutFmt::Webp => "image/webp",
            OutFmt::Png => "image/png",
            OutFmt::Jxl => "image/jxl",
        }
    }
}

/// How the picture meets the thumbnail box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fit {
    /// Fill the box, cropping the overflow around the centre (upstream's default).
    Crop,
    /// Fit inside the box, whole picture kept (`f`).
    Contain,
}

/// A parsed `?th=` value: `<fmt>[f][3]`, e.g. `w`, `j`, `wf`, `w3`, `pf3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Spec {
    pub fmt: OutFmt,
    pub fit: Fit,
    /// 1, or 3 for high-density screens (`3`).
    pub scale: u32,
}

impl Spec {
    /// `None` for a format we do not produce (the audio transcodes are [`crate::AudioFmt`]).
    /// A bare `?th` (upstream answers 500) gets JPEG, which every client shows.
    pub fn parse(s: &str, default_fit: Fit) -> Option<Spec> {
        let mut chars = s.chars();
        let fmt = match chars.next() {
            None => OutFmt::Jpeg,
            Some('j') => OutFmt::Jpeg,
            Some('w') => OutFmt::Webp,
            Some('p') => OutFmt::Png,
            Some('x') => OutFmt::Jxl,
            Some(_) => return None,
        };
        let mut spec = Spec {
            fmt,
            fit: default_fit,
            scale: 1,
        };
        for c in chars {
            match c {
                'f' => spec.fit = Fit::Contain,
                '3' => spec.scale = 3,
                _ => return None,
            }
        }
        Some(spec)
    }

    /// A stable text form for the cache key.
    pub(crate) fn key(&self) -> String {
        let fit = match self.fit {
            Fit::Crop => "c",
            Fit::Contain => "f",
        };
        format!("{}{fit}{}", self.fmt.extension(), self.scale)
    }
}

/// Where a thumbnail comes from, decided by the file's extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Decoded in-process by the pure-Rust `image` crate.
    Raster(image::ImageFormat),
    /// JPEG XL, in-process (`jxl-oxide`).
    Jxl,
    /// SVG, in-process (`resvg`), with no access to other files.
    Svg,
    /// An image format only ffmpeg reads here (HEIC, AVIF, JPEG 2000): the first frame.
    MediaImage,
    /// A video: a frame a third of the way in. Audio: its embedded cover, if any.
    Video,
    Audio,
    /// A camera RAW file (`rawler`, in-process): its embedded preview, else developed.
    Raw,
    /// The first page (`pdftoppm`).
    Pdf,
    /// A comic's (`.cbz`) first page.
    Comic,
    /// The preview an office file carries, else Euro-Office's rendering of page 1.
    Office,
}

/// What a file can be thumbnailed from, by extension (case-insensitive).
pub fn kind_of(ext: &str) -> Option<Kind> {
    use image::ImageFormat as F;
    let ext = ext.to_ascii_lowercase();
    Some(match ext.as_str() {
        "jpg" | "jpeg" | "jfif" | "jpe" => Kind::Raster(F::Jpeg),
        "png" | "apng" => Kind::Raster(F::Png),
        "gif" => Kind::Raster(F::Gif),
        "webp" => Kind::Raster(F::WebP),
        "bmp" => Kind::Raster(F::Bmp),
        "tif" | "tiff" => Kind::Raster(F::Tiff),
        "ico" => Kind::Raster(F::Ico),
        "qoi" => Kind::Raster(F::Qoi),
        "pbm" | "pgm" | "ppm" | "pnm" | "pam" => Kind::Raster(F::Pnm),
        "hdr" => Kind::Raster(F::Hdr),
        "jxl" => Kind::Jxl,
        "svg" => Kind::Svg,
        "heic" | "heif" | "heics" | "heifs" | "avif" | "jp2" | "j2k" | "jpx" => Kind::MediaImage,
        "mp4" | "m4v" | "mkv" | "webm" | "mov" | "avi" | "wmv" | "flv" | "mpg" | "mpeg" | "ts"
        | "m2ts" | "mts" | "3gp" | "ogv" | "vob" | "h264" | "h265" | "hevc" => Kind::Video,
        "mp3" | "flac" | "m4a" | "m4b" | "aac" | "ogg" | "oga" | "opus" | "wma" | "alac" | "wv"
        | "ape" | "wav" | "aif" | "aiff" | "mka" | "weba" | "ac3" | "dts" | "mpc" | "tta"
        | "amr" | "au" => Kind::Audio,
        // upstream's th-r-raw list (libraw's); rawler reads these makers' formats
        "3fr" | "arw" | "cr2" | "cr3" | "crw" | "dcr" | "dng" | "erf" | "k25" | "kdc" | "mdc"
        | "mef" | "mos" | "mrw" | "nef" | "nrw" | "orf" | "pef" | "raf" | "raw" | "rw2" | "sr2"
        | "srf" | "srw" | "x3f" | "iiq" => Kind::Raw,
        "pdf" => Kind::Pdf,
        "cbz" => Kind::Comic,
        "odt" | "ott" | "ods" | "ots" | "odp" | "otp" | "odg" | "docx" | "docm" | "dotx"
        | "dotm" | "xlsx" | "xlsm" | "xlsb" | "xltx" | "xltm" | "pptx" | "pptm" | "ppsx"
        | "ppsm" | "potx" | "potm" | "doc" | "xls" | "ppt" | "rtf" => Kind::Office,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs() {
        let w = Spec::parse("w", Fit::Crop).unwrap();
        assert_eq!((w.fmt, w.fit, w.scale), (OutFmt::Webp, Fit::Crop, 1));
        let j = Spec::parse("jf3", Fit::Crop).unwrap();
        assert_eq!((j.fmt, j.fit, j.scale), (OutFmt::Jpeg, Fit::Contain, 3));
        assert_eq!(Spec::parse("", Fit::Contain).unwrap().fmt, OutFmt::Jpeg);
        assert_eq!(Spec::parse("xf", Fit::Crop).unwrap().fmt, OutFmt::Jxl);
        assert!(
            Spec::parse("opus", Fit::Crop).is_none(),
            "audio transcodes are not pictures"
        );
        assert!(Spec::parse("wz", Fit::Crop).is_none());
        assert_eq!(kind_of("JPG"), Some(Kind::Raster(image::ImageFormat::Jpeg)));
        assert_eq!(kind_of("txt"), None);
    }
}
