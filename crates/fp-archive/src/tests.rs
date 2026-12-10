use std::io::Cursor;

use fp_vfs::{Identity, VPath, Vfs, Walker};

use super::*;
use zip::write::SimpleFileOptions;

fn tree() -> (tempfile::TempDir, Vfs) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("v/sub/deep")).unwrap();
    std::fs::write(p.join("v/a.txt"), "hello").unwrap();
    std::fs::write(p.join("v/sub/deep/b.bin"), vec![7u8; 100_000]).unwrap();
    std::fs::write(p.join("v/.dot"), "x").unwrap();
    let cfg = format!("[/]\n  {}/v\n  accs:\n    r: *\n", p.display());
    let cfg = fp_config::Config::from_str("t", &cfg).unwrap();
    (d, Vfs::new(&cfg))
}

fn archive(vfs: &Vfs, fmt: Format) -> (Vec<u8>, Stats) {
    let id = Identity::ANONYMOUS;
    let mut out = Vec::new();
    let st = write(
        fmt,
        &ArchiveRoot::none(),
        Walker::new(vfs, &id, VPath::ROOT, true),
        &mut out,
    )
    .unwrap();
    (out, st)
}

#[test]
fn zip_roundtrip_with_python_compatible_reader() {
    let (_d, vfs) = tree();
    let (bytes, st) = archive(&vfs, Format::ZIP);
    assert_eq!(
        st,
        Stats {
            files: 2,
            dirs: 2,
            bytes: 100_005,
            skipped: 0
        },
        "no dotfiles without `.`"
    );
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let names: Vec<_> = z.file_names().map(|n| n.unwrap().into_owned()).collect();
    assert!(
        names.contains(&"sub/deep/b.bin".to_string()) && names.contains(&"sub/".to_string()),
        "{names:?}"
    );
    let mut s = String::new();
    z.by_name("a.txt").unwrap().read_to_string(&mut s).unwrap();
    assert_eq!(s, "hello");
}

/// Every tar flavour (gnu / pax, plain / gz / bz2 / xz) unpacks to the same entries; a long
/// non-ASCII name survives in pax (a `path` record) and in gnu (a long-name entry).
#[test]
fn every_tar_flavour_roundtrips() {
    let (d, vfs) = tree();
    let long = format!("{}/ünïcödé-{}.txt", "x".repeat(120), "y".repeat(60));
    std::fs::create_dir_all(d.path().join("v").join(&long).parent().unwrap()).unwrap();
    std::fs::write(d.path().join("v").join(&long), "long").unwrap();
    for q in ["", "pax", "gz", "pax,gz:9", "bz2", "xz", "pax,xz:0", "tgz"] {
        let fmt = Format::from_query(None, Some(q)).unwrap();
        let Format::Tar(t) = fmt else { panic!() };
        assert_eq!(t.pax, q.contains("pax"), "{q}");
        let (bytes, _) = archive(&vfs, fmt);
        let reader: Box<dyn Read> = match t.cmp {
            TarCmp::None => Box::new(Cursor::new(bytes)),
            TarCmp::Gz(_) => Box::new(flate2::read::GzDecoder::new(Cursor::new(bytes))),
            TarCmp::Bz2(_) => Box::new(bzip2::read::BzDecoder::new(Cursor::new(bytes))),
            TarCmp::Xz(_) => Box::new(lzma_rust2::XzReader::new(Cursor::new(bytes), false)),
        };
        let mut a = tar::Archive::new(reader);
        let mut found = Vec::new();
        for e in a.entries().unwrap() {
            let mut e = e.unwrap();
            let path = e.path().unwrap().to_string_lossy().into_owned();
            let mut buf = Vec::new();
            e.read_to_end(&mut buf).unwrap();
            found.push((path, buf.len()));
        }
        assert!(
            found.contains(&("sub/deep/b.bin".into(), 100_000)),
            "{q}: {found:?}"
        );
        assert!(found.contains(&("a.txt".into(), 5)), "{q}");
        assert!(found.contains(&(long.clone(), 4)), "{q}: {found:?}");
    }
    assert_eq!(
        Format::from_query(None, Some("gz:9")).unwrap().extension(),
        "tar.gz"
    );
    assert_eq!(
        Format::from_query(None, Some("xz")).unwrap().mime(),
        "application/x-xz"
    );
}

/// The zip flavours: names in UTF-8 or cp437, CRC first or streamed; every one reads back with
/// the `zip` crate, with the right flags.
#[test]
fn every_zip_flavour_roundtrips() {
    let (d, vfs) = tree();
    std::fs::write(d.path().join("v/café ☕?.txt"), "coffee").unwrap();
    for (q, names, crc_first) in [
        ("", ZipNames::Utf8, false),
        ("utf", ZipNames::Utf8, false),
        ("dos", ZipNames::Cp437, false),
        ("crc", ZipNames::Cp437, true),
        ("utf,crc", ZipNames::Utf8, true),
    ] {
        let fmt = Format::from_query(Some(q), None).unwrap();
        assert_eq!(fmt, Format::Zip(ZipOpts { names, crc_first }), "{q}");
        let (bytes, _) = archive(&vfs, fmt);
        let mut z = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let want = match names {
            ZipNames::Utf8 => "café ☕?.txt".to_owned(),
            // é is in cp437 (0x82); ☕ and ? are not names it can carry
            ZipNames::Cp437 => "café __.txt".to_owned(),
        };
        let all: Vec<String> = z.file_names().map(|n| n.unwrap().into_owned()).collect();
        let mut s = String::new();
        z.by_name(&want)
            .unwrap_or_else(|e| panic!("{q}: {e}: {all:?}"))
            .read_to_string(&mut s)
            .unwrap();
        assert_eq!(s, "coffee", "{q}");
        let mut big = Vec::new();
        z.by_name("sub/deep/b.bin")
            .unwrap()
            .read_to_end(&mut big)
            .unwrap();
        assert_eq!(big, vec![7u8; 100_000], "{q}");
        assert!(z.by_name("sub/").unwrap().is_dir(), "{q}");
    }
}

#[test]
fn cp437_table_matches_the_code_page() {
    assert_eq!(zipw::cp437("aÇ"), [b'a', 0x80]);
    assert_eq!(zipw::cp437("■\u{a0}"), [0xFE, 0xFF]);
    assert_eq!(zipw::cp437("日?"), [b'_', b'_']);
}

#[test]
fn exact_len_pads_and_cuts() {
    let mut out = Vec::new();
    ExactLen::new(Cursor::new(b"abc".to_vec()), 5)
        .read_to_end(&mut out)
        .unwrap();
    assert_eq!(out, b"abc\0\0");
    out.clear();
    ExactLen::new(Cursor::new(b"abcdef".to_vec()), 2)
        .read_to_end(&mut out)
        .unwrap();
    assert_eq!(out, b"ab");
}

#[test]
fn zls_and_zget() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("c.cbz");
    {
        let mut z = zip::ZipWriter::new(File::create(&p).unwrap());
        let o = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        z.start_file("001.jpg", o).unwrap();
        z.write_all(&[1u8; 5000]).unwrap();
        z.add_directory("extra/", o).unwrap();
        z.finish().unwrap();
    }
    let l = zls(File::open(&p).unwrap()).unwrap();
    assert_eq!(
        l[0],
        ZEntry {
            name: "001.jpg".into(),
            size: 5000
        }
    );
    assert_eq!(zget_size(File::open(&p).unwrap(), "001.jpg").unwrap(), 5000);
    let mut out = Vec::new();
    assert_eq!(
        zget(File::open(&p).unwrap(), "001.jpg", &mut out).unwrap(),
        5000
    );
    assert!(matches!(
        zget_size(File::open(&p).unwrap(), "nope"),
        Err(ZipError::NoEntry)
    ));
    assert!(matches!(
        zget_size(File::open(&p).unwrap(), "extra/"),
        Err(ZipError::NoEntry)
    ));
    std::fs::write(d.path().join("x.zip"), "not a zip").unwrap();
    assert!(matches!(
        zls(File::open(d.path().join("x.zip")).unwrap()),
        Err(ZipError::NotZip)
    ));
}

#[test]
fn archive_root_matches_upstream_naming() {
    assert_eq!(ArchiveRoot::folder("music").entry("a.mp3"), "music/a.mp3");
    // the root, and a hidden folder: no dot-folder appears on unpacking
    assert_eq!(ArchiveRoot::folder("").entry("a"), "top/a");
    assert_eq!(ArchiveRoot::folder(".conf").entry("a"), "conf/a");
    assert_eq!(ArchiveRoot::folder("..").entry("a"), "top/a");
    assert_eq!(ArchiveRoot::none().entry("x/a"), "x/a");
    // ?name=: blank is none; climbing segments are dropped
    assert_eq!(ArchiveRoot::named("").entry("a"), "a");
    assert_eq!(ArchiveRoot::named("../../etc/./x").entry("a"), "etc/x/a");
    assert_eq!(ArchiveRoot::named("/abs\\win").entry("a"), "abs/win/a");
}
