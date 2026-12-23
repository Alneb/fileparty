use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use image::{DynamicImage, Rgb, RgbImage};

use super::*;

fn thumber() -> Thumber {
    Thumber::new(Settings::detect(2, None))
}

fn job(hist: &Path, file: &Path, spec: &str) -> Job {
    let ext = file
        .extension()
        .unwrap()
        .to_str()
        .unwrap()
        .to_ascii_lowercase();
    Job {
        hist: hist.to_owned(),
        rel: file.file_name().unwrap().to_str().unwrap().to_owned(),
        file: File::open(file).unwrap(),
        kind: kind_of(&ext).unwrap(),
        ext,
        spec: Spec::parse(spec, Fit::Crop).unwrap(),
        size: (320, 256),
        quality: 40,
        spectro: fp_config::Spectro::NoCover,
        spectro_log: false,
    }
}

/// A 400x200 picture: left half red, right half blue.
fn halves() -> RgbImage {
    RgbImage::from_fn(400, 200, |x, _| {
        if x < 200 {
            Rgb([255, 0, 0])
        } else {
            Rgb([0, 0, 255])
        }
    })
}

fn decode_thumb(t: &Thumb) -> DynamicImage {
    image::open(&t.path).unwrap()
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Runtime::new().unwrap()
}

#[test]
fn png_to_webp_cached_and_shared() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("a.png");
    halves().save(&src).unwrap();
    let th = thumber();
    let rt = rt();
    // two at once: one makes it, the other waits for the same result
    let (a, b) = rt.block_on(async {
        tokio::join!(
            th.get(job(d.path(), &src, "w")),
            th.get(job(d.path(), &src, "w"))
        )
    });
    let (a, b) = (a.expect("thumbnail"), b.expect("thumbnail"));
    assert_eq!(a.path, b.path);
    assert!(a.path.starts_with(d.path().join("th")));
    assert_eq!(std::fs::read(&a.path).unwrap()[8..12], *b"WEBP");
    let img = decode_thumb(&a);
    // 400x200 into 320x256, cropped: each side capped by the box (upstream), 320x200
    assert_eq!((img.width(), img.height()), (320, 200));
    // cached: the second request does not rewrite it
    let m1 = std::fs::metadata(&a.path).unwrap().modified().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let c = rt.block_on(th.get(job(d.path(), &src, "w"))).unwrap();
    assert_eq!(std::fs::metadata(&c.path).unwrap().modified().unwrap(), m1);
    // another shape is another entry; JPEG is JPEG
    let j = rt.block_on(th.get(job(d.path(), &src, "jf"))).unwrap();
    assert_ne!(j.path, a.path);
    assert_eq!(std::fs::read(&j.path).unwrap()[..2], [0xff, 0xd8]);
    assert_eq!(decode_thumb(&j).width(), 320);
    // the file changes: a new entry
    std::thread::sleep(Duration::from_millis(10));
    RgbImage::from_pixel(10, 10, Rgb([0, 255, 0]))
        .save(&src)
        .unwrap();
    let n = rt.block_on(th.get(job(d.path(), &src, "w"))).unwrap();
    assert_ne!(n.path, a.path);
    assert_ne!(n.etag, a.etag);
}

/// A JPEG with an EXIF Orientation tag (6 = rotate 90° clockwise to display).
fn jpeg_with_orientation(img: &RgbImage, orientation: u8) -> Vec<u8> {
    let mut plain = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut plain, 90)
        .encode_image(img)
        .unwrap();
    let mut tiff = b"II*\0\x08\0\0\0\x01\0".to_vec(); // little endian, IFD at 8, 1 entry
    tiff.extend([0x12, 0x01, 3, 0, 1, 0, 0, 0, orientation, 0, 0, 0]); // 0x0112 SHORT 1
    tiff.extend([0, 0, 0, 0]); // no next IFD
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend(&tiff);
    let len = (app1.len() + 2) as u16;
    let mut out = vec![0xff, 0xd8, 0xff, 0xe1];
    out.extend(len.to_be_bytes());
    out.extend(app1);
    out.extend(&plain[2..]);
    out
}

#[test]
fn exif_orientation_is_applied() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("rot.jpg");
    std::fs::write(&src, jpeg_with_orientation(&halves(), 6)).unwrap();
    let t = rt()
        .block_on(thumber().get(job(d.path(), &src, "jf")))
        .unwrap();
    let img = decode_thumb(&t).to_rgb8();
    // 400x200 turned upright is 200x400 (portrait); red (the left) is now on top
    assert!(
        img.height() > img.width(),
        "{}x{}",
        img.width(),
        img.height()
    );
    let top = img.get_pixel(img.width() / 2, 5);
    let bottom = img.get_pixel(img.width() / 2, img.height() - 5);
    assert!(top[0] > 200 && top[2] < 60, "top {top:?}");
    assert!(bottom[2] > 200 && bottom[0] < 60, "bottom {bottom:?}");
}

#[test]
fn broken_files_are_remembered_as_none() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("bad.jpg");
    std::fs::write(&src, b"\xff\xd8\xff\xe0 not really a jpeg").unwrap();
    let th = thumber();
    let rt = rt();
    assert!(rt.block_on(th.get(job(d.path(), &src, "w"))).is_none());
    let markers: Vec<_> = walk(&d.path().join("th"));
    assert_eq!(markers.len(), 1, "one 'none' marker");
    assert_eq!(std::fs::metadata(&markers[0]).unwrap().len(), 0);
    assert!(rt.block_on(th.get(job(d.path(), &src, "w"))).is_none());
}

fn walk(p: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
        if e.file_type().unwrap().is_dir() {
            out.extend(walk(&e.path()));
        } else {
            out.push(e.path());
        }
    }
    out
}

#[test]
fn svg_cannot_read_other_files() {
    let d = tempfile::tempdir().unwrap();
    let secret = d.path().join("secret.png");
    RgbImage::from_pixel(50, 50, Rgb([255, 0, 0]))
        .save(&secret)
        .unwrap();
    let src = d.path().join("x.svg");
    std::fs::write(
        &src,
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="100" height="100">
<rect width="100" height="100" fill="white"/>
<image x="0" y="0" width="100" height="100" xlink:href="{}"/>
<image x="0" y="0" width="100" height="100" href="file://{}"/>
</svg>"#,
            secret.display(),
            secret.display()
        ),
    )
    .unwrap();
    let t = rt()
        .block_on(thumber().get(job(d.path(), &src, "p")))
        .unwrap();
    let img = decode_thumb(&t).to_rgba8();
    assert!(
        img.pixels().all(|p| !(p[0] > 200 && p[1] < 50)),
        "the referenced file was drawn"
    );
}

/// A zip holding `files`.
fn zip_with(path: &Path, files: &[(&str, &[u8])]) {
    let mut z = zip::ZipWriter::new(File::create(path).unwrap());
    for (name, data) in files {
        z.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(data).unwrap();
    }
    z.finish().unwrap();
}

#[test]
fn office_embedded_previews() {
    let d = tempfile::tempdir().unwrap();
    let mut png = Vec::new();
    DynamicImage::ImageRgb8(halves())
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let odt = d.path().join("a.odt");
    zip_with(
        &odt,
        &[
            ("mimetype", b"application/vnd.oasis.opendocument.text"),
            ("Thumbnails/thumbnail.png", &png),
        ],
    );
    let docx = d.path().join("b.docx");
    zip_with(&docx, &[("word/document.xml", b"<w/>")]);
    let th = thumber();
    let rt = rt();
    let t = rt
        .block_on(th.get(job(d.path(), &odt, "w")))
        .expect("embedded preview");
    assert_eq!(decode_thumb(&t).height(), 200);
    // no preview inside and no converter configured: none
    assert!(rt.block_on(th.get(job(d.path(), &docx, "w"))).is_none());
}

#[test]
fn comics_show_their_first_page() {
    let d = tempfile::tempdir().unwrap();
    let mut png = Vec::new();
    DynamicImage::ImageRgb8(halves())
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let (cbz, none) = (d.path().join("a.cbz"), d.path().join("b.cbz"));
    zip_with(
        &cbz,
        &[
            ("info.txt", b"x"),
            ("__MACOSX/a.png", b"not a picture"),
            ("p02.png", b"not a picture either"),
            ("P01.png", &png),
        ],
    );
    zip_with(&none, &[("info.txt", b"x")]);
    let th = thumber();
    let rt = rt();
    assert!(rt.block_on(th.get(job(d.path(), &cbz, "w"))).is_some());
    assert!(rt.block_on(th.get(job(d.path(), &none, "w"))).is_none());
}

fn have(tool: &str) -> bool {
    fp_sandbox::which(tool).is_some()
}

#[test]
fn video_frame_through_the_sandbox() {
    if !have("ffmpeg") || !have("ffprobe") {
        eprintln!("skipped: no ffmpeg");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("v.mp4");
    let ok = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=3:size=640x360:rate=10",
        ])
        .args(["-pix_fmt", "yuv420p", "-y"])
        .arg(&src)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let th = thumber();
    eprintln!("sandbox: {}", th.settings().sandbox.name());
    let t = rt()
        .block_on(th.get(job(d.path(), &src, "w")))
        .expect("a frame");
    let img = decode_thumb(&t);
    assert_eq!((img.width(), img.height()), (320, 256));
}

#[test]
fn pdf_first_page() {
    if !have("pdftoppm") {
        eprintln!("skipped: no pdftoppm");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("p.pdf");
    std::fs::write(&src, minimal_pdf()).unwrap();
    let t = rt()
        .block_on(thumber().get(job(d.path(), &src, "jf")))
        .expect("page 1");
    let img = decode_thumb(&t);
    // A4-ish portrait page fitted into 320x256
    assert_eq!(img.height(), 256);
    assert!(img.width() < 256);
}

/// A one-page PDF (595x842) with a black square, offsets computed.
fn minimal_pdf() -> Vec<u8> {
    let content = b"0 0 0 rg 100 100 200 200 re f";
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R >>".to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{}\nendstream",
            content.len(),
            String::from_utf8_lossy(content)
        ),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
    for o in offs {
        out.extend(format!("{o:010} 00000 n \n").bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        )
        .bytes(),
    );
    out
}

#[test]
fn cleaner_drops_old_entries() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("a.png");
    halves().save(&src).unwrap();
    let t = rt()
        .block_on(thumber().get(job(d.path(), &src, "w")))
        .unwrap();
    assert_eq!(
        Thumber::clean(
            &[d.path().to_owned()],
            Cache::Thumbs,
            Duration::from_secs(3600)
        ),
        0
    );
    let old = SystemTime::now() - Duration::from_secs(7200);
    File::options()
        .write(true)
        .open(&t.path)
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert_eq!(
        Thumber::clean(
            &[d.path().to_owned()],
            Cache::Thumbs,
            Duration::from_secs(3600)
        ),
        1
    );
    assert!(!t.path.exists());
    assert!(
        !d.path().join("th").join(&t.etag[..2]).exists(),
        "empty folders go too"
    );
}

fn audio_job(hist: &Path, file: &Path, fmt: AudioFmt) -> AudioJob {
    AudioJob {
        hist: hist.to_owned(),
        rel: file.file_name().unwrap().to_str().unwrap().to_owned(),
        file: File::open(file).unwrap(),
        fmt,
    }
}

/// `format=duration` and the first stream's codec of a file, by ffprobe.
fn probe(p: &Path) -> (String, String, String) {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration,format_name:stream=codec_name:format_tags=lyrics",
            "-of",
            "default=nw=1",
        ])
        .arg(p)
        .output()
        .unwrap();
    let txt = String::from_utf8_lossy(&out.stdout).into_owned();
    let get = |k: &str| {
        txt.lines()
            .find_map(|l| l.strip_prefix(k))
            .unwrap_or("")
            .to_owned()
    };
    (get("codec_name="), get("duration="), txt)
}

#[test]
fn audio_transcodes_through_the_sandbox() {
    if !have("ffmpeg") || !have("ffprobe") {
        eprintln!("skipped: no ffmpeg");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("song.flac");
    // 3 s of stereo with a 2 KiB "lyrics" tag (upstream's big_tags drops those)
    let lyrics = "la ".repeat(700);
    let ok = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=3",
            "-ac",
            "2",
        ])
        .args([
            "-metadata",
            &format!("lyrics={lyrics}"),
            "-metadata",
            "title=t",
            "-y",
        ])
        .arg(&src)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let th = thumber();
    let s = th.settings();
    assert_eq!(s.audio_format(AudioFmt::Flac), None, "flac is opt-in");
    let rt = rt();
    for want in [AudioFmt::Opus, AudioFmt::Owa, AudioFmt::Mp3] {
        let Some(fmt) = s.audio_format(want) else {
            eprintln!("skipped {want:?}: this ffmpeg cannot write it");
            continue;
        };
        let a = rt
            .block_on(th.audio(audio_job(d.path(), &src, fmt)))
            .unwrap_or_else(|| panic!("{fmt:?}"));
        let (codec, dur, txt) = probe(&a.path);
        let want_codec = if fmt == AudioFmt::Mp3 { "mp3" } else { "opus" };
        assert_eq!(codec, want_codec, "{txt}");
        // a seekable output: the muxer filled in the duration (a pipe left WebM without one)
        let dur: f64 = dur
            .parse()
            .unwrap_or_else(|_| panic!("{fmt:?} has no duration: {txt}"));
        assert!((dur - 3.0).abs() < 0.1, "{fmt:?} {dur}");
        if fmt == AudioFmt::Opus {
            assert!(!txt.contains("la la"), "the big tag is dropped: {txt}");
        }
        // cached: the same entry, not made again
        let mtime = std::fs::metadata(&a.path).unwrap().modified().unwrap();
        let b = rt
            .block_on(th.audio(audio_job(d.path(), &src, fmt)))
            .unwrap();
        assert_eq!(
            (b.path.clone(), b.etag.clone()),
            (a.path.clone(), a.etag.clone())
        );
        assert_eq!(
            std::fs::metadata(&b.path).unwrap().modified().unwrap(),
            mtime
        );
    }
    // caf: ffmpeg 8.1 cannot put opus in CAF; then it is answered with mp3, as `no-caf`
    let caf = s.audio_format(AudioFmt::Caf);
    assert!(
        matches!(caf, Some(AudioFmt::Caf | AudioFmt::Mp3)),
        "{caf:?}"
    );

    // not audio at all: no transcode, remembered (an empty entry), not retried
    let fake = d.path().join("fake.mp3");
    std::fs::write(&fake, b"not an mp3 at all").unwrap();
    assert!(
        rt.block_on(th.audio(audio_job(d.path(), &fake, AudioFmt::Opus)))
            .is_none()
    );
    let empties = walk(&d.path().join("ac"))
        .into_iter()
        .filter(|p| std::fs::metadata(p).unwrap().len() == 0)
        .count();
    assert_eq!(empties, 1);
}

#[test]
fn the_transcode_cache_has_its_own_cleaner() {
    let d = tempfile::tempdir().unwrap();
    for (cache, name) in [("th", "a.webp"), ("ac", "b.opus")] {
        let p = d.path().join(cache).join("ab").join("cd");
        std::fs::create_dir_all(&p).unwrap();
        let f = File::create(p.join(name)).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(7200))
            .unwrap();
    }
    let hist = [d.path().to_owned()];
    assert_eq!(
        Thumber::clean(&hist, Cache::Audio, Duration::from_secs(3600)),
        1
    );
    assert!(
        d.path().join("th/ab/cd/a.webp").exists(),
        "thumbnails untouched"
    );
    assert_eq!(
        Thumber::clean(&hist, Cache::Thumbs, Duration::from_secs(3600)),
        1
    );
}

/// A song: its picture is the embedded cover, else a spectrogram (`th_spec_p`); `?th=p` is the
/// waveform for the seek bar (2048×64, white on transparent, not fitted to the box).
#[test]
fn songs_get_a_cover_a_spectrogram_or_a_waveform() {
    use fp_config::Spectro;
    if !have("ffmpeg") || !have("ffprobe") {
        eprintln!("skipped: no ffmpeg");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let ff = |args: &[&str], out: &Path| {
        let ok = Command::new("ffmpeg")
            .args(["-v", "error"])
            .args(args)
            .arg("-y")
            .arg(out)
            .status()
            .unwrap()
            .success();
        assert!(ok, "ffmpeg fixture {}", out.display());
    };
    // a 3 s tone that gets louder; the second has a red 300×300 cover
    let bare = d.path().join("bare.flac");
    ff(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=3,volume='t/3':eval=frame",
        ],
        &bare,
    );
    let cover_png = d.path().join("c.png");
    ff(
        &["-f", "lavfi", "-i", "color=red:s=300x300", "-frames:v", "1"],
        &cover_png,
    );
    let covered = d.path().join("covered.mp3");
    ff(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=d=3",
            "-i",
            cover_png.to_str().unwrap(),
            "-map",
            "0",
            "-map",
            "1",
            "-c:a",
            "libmp3lame",
            "-c:v",
            "png",
            "-id3v2_version",
            "3",
            "-disposition:v",
            "attached_pic",
        ],
        &covered,
    );
    let th = thumber();
    let rt = rt();
    let with = |f: &Path, spec: &str, p: Spectro| Job {
        spectro: p,
        ..job(d.path(), f, spec)
    };
    let red = |img: &image::RgbaImage| {
        let p = img.get_pixel(img.width() / 2, img.height() / 2).0;
        p[0] > 200 && p[1] < 60 && p[2] < 60
    };

    // no cover: a spectrogram (not "none"), box-sized, with some colour in it
    let t = rt
        .block_on(th.get(with(&bare, "w", Spectro::NoCover)))
        .expect("a spectrogram");
    let img = decode_thumb(&t).into_rgba8();
    assert_eq!((img.width(), img.height()), (320, 256));
    assert!(
        img.pixels()
            .any(|p| p.0[0] > 100 || p.0[1] > 100 || p.0[2] > 100),
        "not all dark"
    );
    // cover only: none for the bare song
    assert!(
        rt.block_on(th.get(with(&bare, "w", Spectro::Never)))
            .is_none()
    );
    // a cover wins under 1, the spectrogram under 2 (separate cache entries)
    let c1 = decode_thumb(
        &rt.block_on(th.get(with(&covered, "w", Spectro::NoCover)))
            .expect("cover"),
    )
    .into_rgba8();
    assert!(red(&c1), "the cover");
    let c2 = decode_thumb(
        &rt.block_on(th.get(with(&covered, "w", Spectro::Always)))
            .expect("spectrogram"),
    )
    .into_rgba8();
    assert!(!red(&c2), "a spectrogram, not the cover");

    // the waveform: PNG, 2048×64, transparent around a white shape that grows left to right
    let w = rt
        .block_on(th.get(job(d.path(), &bare, "p")))
        .expect("a waveform");
    assert_eq!(w.fmt, OutFmt::Png);
    let img = image::open(&w.path).unwrap().into_rgba8();
    assert_eq!((img.width(), img.height()), (2048, 64));
    let column = |x: u32| (0..64).filter(|&y| img.get_pixel(x, y).0[3] > 128).count();
    let (early, late) = (column(200), column(1900));
    assert!(
        late > early && late > 8,
        "louder at the end: {early} → {late} lit pixels"
    );
}

/// `?th=x`: the box-rendered picture as JPEG XL (ffmpeg's libjxl in the sandbox), decoding back
/// to the same picture; `th-no-jxl` turns it off.
#[test]
fn jpeg_xl_output() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("h.png");
    halves().save(&src).unwrap();
    let th = thumber();
    if !th.settings().can_jxl() {
        eprintln!("skipped: this ffmpeg has no libjxl");
        return;
    }
    let t = rt()
        .block_on(th.get(job(d.path(), &src, "x")))
        .expect("a JPEG XL thumbnail");
    assert_eq!(t.fmt, OutFmt::Jxl);
    let data = std::fs::read(&t.path).unwrap();
    assert!(
        data.starts_with(&[0xff, 0x0a]) || data[4..8] == *b"JXL ",
        "a JPEG XL file"
    );
    let img = decode::jxl(std::io::Cursor::new(data)).unwrap().into_rgb8();
    assert_eq!((img.width(), img.height()), (320, 200));
    let (l, r) = (img.get_pixel(40, 100).0, img.get_pixel(280, 100).0);
    assert!(
        l[0] > 200 && l[2] < 60 && r[2] > 200 && r[0] < 60,
        "red | blue: {l:?} {r:?}"
    );
    let off = Thumber::new(Settings::detect(1, None).with_jxl(false));
    assert!(!off.settings().can_jxl());
}

/// Camera RAW (`rawler`): every file in `local/raw-samples/` (git-ignored; public CC0 samples
/// from raw.pixls.us, see docs/THUMBNAILS.md) becomes a box-sized thumbnail that is not blank.
/// Skipped when the folder is absent.
#[test]
fn camera_raw_samples() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../local/raw-samples");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        eprintln!("skipped: no {}", dir.display());
        return;
    };
    let d = tempfile::tempdir().unwrap();
    let th = thumber();
    let rt = rt();
    let mut n = 0;
    for f in rd.flatten().map(|e| e.path()) {
        let t0 = std::time::Instant::now();
        let t = rt
            .block_on(th.get(job(d.path(), &f, "w")))
            .unwrap_or_else(|| panic!("{}: no thumbnail", f.display()));
        let img = decode_thumb(&t).into_rgb8();
        let (w, h) = img.dimensions();
        assert!(w == 320 || h == 256, "{}: {w}x{h}", f.display());
        let lum: Vec<u32> = img
            .pixels()
            .map(|p| p.0.iter().map(|&c| u32::from(c)).sum())
            .collect();
        let (lo, hi) = (lum.iter().min().unwrap(), lum.iter().max().unwrap());
        assert!(hi - lo > 60, "{}: a flat picture ({lo}..{hi})", f.display());
        eprintln!(
            "raw {}: {w}x{h} in {:?}",
            f.file_name().unwrap().to_string_lossy(),
            t0.elapsed()
        );
        n += 1;
    }
    eprintln!("raw samples: {n}");
}
