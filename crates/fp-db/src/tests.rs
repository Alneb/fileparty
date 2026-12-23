use std::time::{Duration, Instant};

use fp_vfs::{Identity, Vfs};

use super::*;
use crate::query::{Expr, Key, Op, Val};

// ---- query language ----

fn sql(q: &str) -> (String, Vec<rusqlite::types::Value>) {
    Query::parse(q).unwrap().to_sql()
}

#[test]
fn query_precedence_and_implicit_and() {
    let q = Query::parse("name like \"*a*\" or not size > 1 date >= 2024").unwrap();
    let Some(Expr::Or(_, right)) = q.expr else {
        panic!("or must bind loosest")
    };
    assert!(matches!(*right, Expr::And(..)), "adjacency is and");
}

#[test]
fn query_values() {
    let q = Query::parse("size >= 1.5").unwrap();
    assert_eq!(
        q.expr,
        Some(Expr::Cmp {
            key: Key::Size,
            op: Op::Ge,
            val: Val::Int(1572864)
        })
    );
    let Some(Expr::Cmp {
        val: Val::Int(t), ..
    }) = Query::parse("date > 2024-02-03T04:05Z").unwrap().expr
    else {
        panic!()
    };
    assert_eq!(t, 1706933100);
    assert_eq!(
        Query::parse("date > 2024").unwrap().expr,
        Some(Expr::Cmp {
            key: Key::Date,
            op: Op::Gt,
            val: Val::Int(1704067200)
        })
    );
    assert!(Query::parse("date > yesterday").is_err());
    assert!(
        Query::parse("w = abc").is_err(),
        "hash prefix needs 16 chars"
    );
    // quoted values keep spaces and escaped quotes; keywords inside quotes are values
    let Some(Expr::Cmp {
        val: Val::Text(t), ..
    }) = Query::parse(r#"title = "say \"and\" or not""#)
        .unwrap()
        .expr
    else {
        panic!()
    };
    assert_eq!(t, r#"say "and" or not"#);
}

#[test]
fn query_errors_are_reported_not_500() {
    for bad in [
        "name",
        "name =",
        "( name = a",
        "name = a )",
        "drop = 1; --",
        "\"x",
        "Name = a",
    ] {
        assert!(Query::parse(bad).is_err(), "{bad}");
    }
    assert!(Query::parse(&"(".repeat(100)).is_err());
    assert!(Query::parse("").unwrap().expr.is_none());
}

#[test]
fn query_sql_binds_everything() {
    let (s, p) = sql(r#"name like "*100%_x*" and artist = "O'Brien""#);
    assert!(!s.contains("O'Brien") && !s.contains("100"), "{s}");
    assert_eq!(p[0], rusqlite::types::Value::Text(r"%100\%\_x%".into()));
    assert!(s.contains("t.k = ?3"), "{s}");
    // `=` with a star is a pattern match (upstream compared against a literal %)
    let (s, _) = sql("name = foo*");
    assert!(s.contains("LIKE"), "{s}");
}

// ---- index + scan + search over a real tree ----

struct Fixture {
    _d: tempfile::TempDir,
    root: std::path::PathBuf,
    vfs: Vfs,
}

fn fixture() -> Fixture {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("v");
    let hist = d.path().join("hist");
    for (p, data) in [
        ("a.txt", &b"hello"[..]),
        ("music/song one.mp3", b"not really mp3"),
        ("music/deep/two.flac", b"0123456789"),
        ("music/.secret.txt", b"s"),
        ("sub/shadowed.txt", b"x"),
        ("priv/p.txt", b"pp"),
    ] {
        let f = root.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, data).unwrap();
    }
    std::fs::create_dir_all(d.path().join("other")).unwrap();
    std::fs::write(d.path().join("other/o.txt"), "o").unwrap();
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {h}\n[accounts]\n  al: alpw\n  bo: bopw\n\
         [/]\n  {r}\n  accs:\n    r: al\n    r.: bo\n  flags:\n    dotsrch\n\
         [/sub]\n  {o}\n  accs:\n    r: bo\n",
        h = hist.display(),
        r = root.display(),
        o = d.path().join("other").display(),
    );
    let cfg = fp_config::Config::from_str("t", &cfg).unwrap();
    let vfs = Vfs::new(&cfg);
    Fixture { _d: d, root, vfs }
}

fn index(f: &Fixture) -> Indexer {
    let ix = Indexer::start(&f.vfs);
    assert!(ix.wait_idle(Duration::from_secs(20)), "{:?}", ix.status());
    ix
}

fn find(f: &Fixture, user: &str, q: &str) -> Vec<String> {
    let id = Identity {
        user: Some(fp_config::UserName::new(user).unwrap()),
        groups: Default::default(),
        share: None,
        scope: None,
    };
    let r = search(
        &f.vfs,
        &id,
        &fp_vfs::VPath::parse("").unwrap(),
        &Query::parse(q).unwrap(),
        100,
        Instant::now() + Duration::from_secs(10),
    )
    .unwrap();
    r.hits.into_iter().map(|h| h.vpath).collect()
}

#[test]
fn scan_and_search_with_permissions() {
    let f = fixture();
    let ix = index(&f);
    let st = ix.status();
    assert_eq!(st.len(), 2, "{st:?}");
    assert_eq!(st["/"].files, 5, "shadowed sub/ not indexed in /: {st:?}");

    assert_eq!(find(&f, "al", "name like *.txt"), ["a.txt", "priv/p.txt"]);
    // bo has `.` on / and reads /sub
    assert_eq!(
        find(&f, "bo", "name like *.txt"),
        ["a.txt", "music/.secret.txt", "priv/p.txt", "sub/o.txt"]
    );
    assert_eq!(find(&f, "al", r#"path = "music""#), ["music/song one.mp3"]);
    assert_eq!(
        find(&f, "al", r#"path = "music" or path like "music/*""#),
        ["music/deep/two.flac", "music/song one.mp3"]
    );
    // path terms go through the `dirs` table: negated, and the root folder ('') included
    assert_eq!(
        find(&f, "al", r#"not path like "music*""#),
        ["a.txt", "priv/p.txt"]
    );
    assert_eq!(
        find(&f, "al", r#"path = "" and name like *.txt"#),
        ["a.txt"]
    );
    assert_eq!(find(&f, "al", "size > 0.00001"), ["music/song one.mp3"]); // > 10.5 bytes
    assert_eq!(find(&f, "al", "").len(), 4);
    ix.stop();
}

#[test]
fn rescan_is_incremental_and_tracks_totals() {
    let f = fixture();
    let ix = index(&f);
    let db = vol_db_path(f.vfs.volumes().find(|v| v.vpath.is_root()).unwrap());
    let c = open_ro(&db).unwrap();
    let info = dir_info(&c, "").unwrap();
    assert_eq!(info.subdirs["music"], (14 + 10 + 1, 3));
    assert!(
        !info.subdirs.contains_key("sub"),
        "mount point is not this volume's folder"
    );
    assert_eq!(root_totals(&c).unwrap(), Some((5 + 14 + 10 + 1 + 2, 5)));
    let id_before: i64 = c
        .query_row("SELECT id FROM files WHERE name = 'a.txt'", [], |r| {
            r.get(0)
        })
        .unwrap();

    // nothing changed on disk: a rescan reads everything and writes nothing (no write lock or
    // commit per folder, no totals recount) — data_version moves on any other connection's commit
    let version = |c: &rusqlite::Connection| -> i64 {
        c.query_row("PRAGMA data_version", [], |r| r.get(0))
            .unwrap()
    };
    let v0 = version(&c);
    ix.rescan_now();
    assert!(ix.wait_idle(Duration::from_secs(20)));
    assert_eq!(
        version(&c),
        v0,
        "an unchanged tree's rescan committed something"
    );

    // change the tree: delete a folder, modify a file, add one
    std::fs::remove_dir_all(f.root.join("music/deep")).unwrap();
    std::fs::write(f.root.join("priv/p.txt"), "longer now").unwrap();
    std::fs::write(f.root.join("new.txt"), "n").unwrap();
    ix.rescan_now();
    assert!(ix.wait_idle(Duration::from_secs(20)));

    let info = dir_info(&c, "").unwrap();
    assert_eq!(info.subdirs["music"], (15, 2));
    assert_eq!(info.subdirs["priv"], (10, 1));
    let n: i64 = c
        .query_row(
            "SELECT count(*) FROM dirs WHERE path LIKE 'music/deep%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0, "vanished folder dropped");
    let id_after: i64 = c
        .query_row("SELECT id FROM files WHERE name = 'a.txt'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        id_before, id_after,
        "unchanged rows are kept, not rewritten"
    );
    assert_eq!(find(&f, "al", "name = new.txt"), ["new.txt"]);
    ix.stop();
}

#[test]
fn busy_guard_pauses_the_scanner() {
    let f = fixture();
    let ix = Indexer::start(&f.vfs);
    let g = ix.busy();
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        ix.status().values().all(|s| s.state != ScanState::Idle),
        "no volume finishes while an upload is running: {:?}",
        ix.status()
    );
    drop(g);
    assert!(ix.wait_idle(Duration::from_secs(20)));
    ix.stop();
}

#[test]
fn requests_slow_the_scanner_but_never_stop_it() {
    let f = fixture();
    let ix = Indexer::start(&f.vfs);
    // someone browses non-stop: the index must still complete (slowed, not paused)
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let browser = {
        let (ix, stop) = (ix.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                ix.touch();
                std::thread::sleep(Duration::from_millis(20));
            }
        })
    };
    assert!(ix.wait_idle(Duration::from_secs(30)), "{:?}", ix.status());
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    browser.join().unwrap();
    ix.stop();
}

#[test]
fn hist_dirs_never_collide() {
    let h = std::path::Path::new("/cfg/hist");
    let a = hist_dir("/w/hdd1/media".as_ref(), None, Some(h));
    let b = hist_dir("/w/hdd2/media".as_ref(), None, Some(h));
    assert_ne!(a, b);
    assert!(
        a.starts_with(h)
            && a.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("media-")
    );
    assert_eq!(
        hist_dir("/v".as_ref(), None, None),
        std::path::Path::new("/v/.hist")
    );
    assert_eq!(
        hist_dir("/v".as_ref(), Some("/x".as_ref()), Some(h)),
        std::path::Path::new("/x")
    );
}

// ---- media tags ----

#[test]
fn ffprobe_json_is_normalised_like_upstream() {
    let j = r#"{
      "streams": [
        {"codec_type": "video", "codec_name": "mjpeg", "disposition": {"attached_pic": 1}},
        {"codec_type": "audio", "codec_name": "mp3", "sample_rate": "44100",
         "channel_layout": "stereo", "bit_rate": "320000", "duration": "201.5",
         "tags": {"title": "stream title"}}
      ],
      "format": {"format_name": "mp3", "duration": "201.534", "bit_rate": "321000",
        "tags": {"TITLE": "Song", "artist": "A", "TPE1": "B", "track": "03/12",
                 "album_artist": "Circle", "date": "2001"}}
    }"#;
    let t: std::collections::HashMap<_, _> = parse_ffprobe(j, "x.mp3").into_iter().collect();
    assert_eq!(
        t["title"],
        TagValue::Text("Song".into()),
        "first source wins"
    );
    assert_eq!(
        t["artist"],
        TagValue::Text("A".into()),
        "artist preferred over tpe1"
    );
    assert_eq!(t[".tn"], TagValue::Int(3));
    assert_eq!(t["circle"], TagValue::Text("Circle".into()));
    assert_eq!(
        t["tdate"],
        TagValue::Text("2001".into()),
        "dates stay text (2001-05-02)"
    );
    assert_eq!(t[".dur"], TagValue::Real(201.534));
    assert_eq!(t[".q"], TagValue::Int(321));
    assert_eq!(t[".aq"], TagValue::Int(320));
    assert_eq!(t["ac"], TagValue::Text("mp3".into()));
    assert!(!t.contains_key("vc"), "cover art is not a video stream");
}

#[test]
fn ffprobe_video() {
    let j = r#"{"streams": [{"codec_type": "video", "codec_name": "h264", "width": 1920,
        "height": 1080, "r_frame_rate": "30000/1001", "pix_fmt": "yuv420p"}],
        "format": {"format_name": "mov,mp4,m4a", "duration": "10.0"}}"#;
    let t: std::collections::HashMap<_, _> = parse_ffprobe(j, "x.mp4").into_iter().collect();
    assert_eq!(t["res"], TagValue::Text("1920x1080".into()));
    assert_eq!(t[".fps"], TagValue::Real(29.97));
    assert_eq!(t["fmt"], TagValue::Text("mov".into()));
}

#[test]
fn tags_from_a_real_file_when_ffmpeg_is_installed() {
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_err()
    {
        eprintln!("ffmpeg missing: skipped");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("v");
    std::fs::create_dir_all(&root).unwrap();
    let st = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=1",
            "-metadata",
            "artist=Tester",
            "-metadata",
            "title=Beep",
        ])
        .arg(root.join("beep.ogg"))
        .status()
        .unwrap();
    assert!(st.success());
    // An MP4 with its index at the end (the mp4 muxer's default) needs a seekable input:
    // ffprobe reads it through `fd:` now, which must still seek.
    let aac = |out: &std::path::Path, title: &str| {
        let st = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=f=220:d=1",
                "-c:a",
                "aac",
            ])
            .args(["-metadata", &format!("title={title}")])
            .arg(out)
            .status()
            .unwrap();
        assert!(st.success());
    };
    aac(&root.join("tail.m4a"), "Tail");
    // docs/SECURITY.md: a DASH manifest posing as an mp3, pointing at a media file outside the
    // volume. ffmpeg detects DASH by content; before §45 ffprobe followed the absolute path and
    // the outside file's codec and channels became this upload's tags.
    let outside = d.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    aac(&outside.join("private.m4a"), "Private");
    std::fs::write(
        root.join("trap.mp3"),
        format!(
            r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" profiles="urn:mpeg:dash:profile:isoff-on-demand:2011" type="static" mediaPresentationDuration="PT10S" minBufferTime="PT1S">
 <Period><AdaptationSet mimeType="audio/mp4"><Representation id="a" bandwidth="1000" codecs="mp4a.40.2">
  <BaseURL>{}</BaseURL>
 </Representation></AdaptationSet></Period></MPD>
"#,
            outside.join("private.m4a").display()
        ),
    )
    .unwrap();
    let cfg = format!(
        "[global]\n  e2ds\n  e2ts\n[/]\n  {}\n  accs:\n    r: *\n",
        root.display()
    );
    let vfs = Vfs::new(&fp_config::Config::from_str("t", &cfg).unwrap());
    let ix = Indexer::start(&vfs);
    assert!(ix.wait_idle(Duration::from_secs(30)));
    let r = search(
        &vfs,
        &Identity::ANONYMOUS,
        &fp_vfs::VPath::parse("").unwrap(),
        &Query::parse("artist = tester and .dur > 0.5").unwrap(),
        10,
        Instant::now() + Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(r.hits.len(), 1, "{:?}", ix.status());
    assert_eq!(r.hits[0].tags["title"], TagValue::Text("Beep".into()));
    assert!(
        r.tag_order
            .starts_with(&["artist".to_string(), "title".to_string()]),
        "{:?}",
        r.tag_order
    );
    let aac_files = search(
        &vfs,
        &Identity::ANONYMOUS,
        &fp_vfs::VPath::parse("").unwrap(),
        &Query::parse("ac = aac").unwrap(),
        10,
        Instant::now() + Duration::from_secs(5),
    )
    .unwrap()
    .hits
    .into_iter()
    .map(|h| h.vpath)
    .collect::<Vec<_>>();
    assert_eq!(
        aac_files,
        ["tail.m4a"],
        "the tail-index mp4 is read; the manifest gets nothing from outside the volume"
    );
    ix.stop();
}

// ---- lazy content hashing ----

/// A stand-in for the up2k wark: the length read and a checksum of the bytes.
fn fake_hash(r: &mut dyn std::io::Read, size: u64) -> std::io::Result<String> {
    let mut v = Vec::new();
    r.read_to_end(&mut v)?;
    if v.len() as u64 != size {
        return Err(std::io::Error::other("size changed"));
    }
    Ok(format!(
        "h{size}-{}",
        v.iter().map(|&b| b as u64).sum::<u64>()
    ))
}

#[test]
fn contents_are_hashed_lazily_except_nohash() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("v");
    std::fs::create_dir_all(root.join("film")).unwrap();
    std::fs::write(root.join("a.txt"), "ab").unwrap();
    std::fs::write(root.join("film/big.mkv"), "zzz").unwrap();
    std::fs::write(root.join("empty"), "").unwrap();
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {h}\n[/]\n  {r}\n  accs:\n    r: *\n  flags:\n    nohash: \\.mkv$\n",
        h = d.path().join("hist").display(),
        r = root.display(),
    );
    let cfg = fp_config::Config::from_str("t", &cfg).unwrap();
    let vfs = Vfs::new(&cfg);
    let ix = Indexer::start_with(&vfs, Some(fake_hash));
    assert!(ix.wait_idle(Duration::from_secs(20)), "{:?}", ix.status());
    let c = open_ro(&vol_db_path(vfs.volumes().next().unwrap())).unwrap();
    let hash = |name: &str| -> Option<String> {
        c.query_row("SELECT hash FROM files WHERE name = ?1", [name], |r| {
            r.get(0)
        })
        .unwrap()
    };
    assert_eq!(hash("a.txt").as_deref(), Some("h2-195"));
    assert_eq!(hash("big.mkv"), None, "nohash: never read");
    assert_eq!(hash("empty"), None, "nothing to hash");
    assert_eq!(
        ix.status()["/"].unhashed,
        0,
        "nohash files are not work left"
    );

    // a changed file loses nothing it should not: the scan updates the row, the hasher redoes it
    std::fs::write(root.join("a.txt"), "abc").unwrap();
    let t = std::time::SystemTime::now() + Duration::from_secs(5);
    std::fs::File::options()
        .write(true)
        .open(root.join("a.txt"))
        .unwrap()
        .set_modified(t)
        .unwrap();
    ix.rescan_now();
    assert!(ix.wait_idle(Duration::from_secs(20)));
    assert_eq!(hash("a.txt").as_deref(), Some("h3-294"));
    ix.stop();
}

#[test]
fn concurrent_opens_migrate_once() {
    // the indexer and the upload registry open a fresh index at the same moment at startup;
    // both used to run the same ALTER ("duplicate column name: poke")
    for round in 0..20 {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("i.db");
        let ts: Vec<_> = (0..4)
            .map(|_| {
                let p = p.clone();
                std::thread::spawn(move || open_rw(&p).map(|_| ()))
            })
            .collect();
        for t in ts {
            t.join()
                .unwrap()
                .unwrap_or_else(|e| panic!("round {round}: {e}"));
        }
    }
}

#[test]
fn databases_are_created_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("fileparty-index.db");
    let c = open_rw(&path).unwrap();
    // a write, so the WAL and its index exist too
    c.execute_batch("CREATE TABLE IF NOT EXISTS t (x); INSERT INTO t VALUES (1);")
        .unwrap();
    for f in [
        "fileparty-index.db",
        "fileparty-index.db-wal",
        "fileparty-index.db-shm",
    ] {
        let mode = std::fs::metadata(d.path().join(f))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{f}: {mode:o}");
    }
}

#[test]
fn indexer_threads_run_at_idle_cpu_policy() {
    use thread_priority::unix::{NormalThreadSchedulePolicy, ThreadSchedulePolicy};
    let policy = std::thread::spawn(|| {
        crate::scan::lower_priority();
        thread_priority::unix::thread_schedule_policy().unwrap()
    })
    .join()
    .unwrap();
    assert_eq!(
        policy,
        ThreadSchedulePolicy::Normal(NormalThreadSchedulePolicy::Idle),
        "requests must always win the CPU over indexing"
    );
}

/// `e2v`: content changed underneath (same size, mtime and inode — bit rot, or a tool that
/// restores mtimes) is found by the next start's verify pass; `e2vu` stores the disk's hash.
#[test]
fn e2vu_finds_silent_corruption_and_updates_the_index() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("v");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("good.bin"), "abc").unwrap();
    std::fs::write(root.join("rot.bin"), "abc").unwrap();
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {h}\n[/]\n  {r}\n  accs:\n    r: *\n  flags:\n    e2vu\n",
        h = d.path().join("hist").display(),
        r = root.display(),
    );
    let cfg = fp_config::Config::from_str("t", &cfg).unwrap();
    let vfs = Vfs::new(&cfg);
    let db = vol_db_path(vfs.volumes().next().unwrap());
    let hash = |name: &str| -> Option<String> {
        open_ro(&db)
            .unwrap()
            .query_row("SELECT hash FROM files WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .unwrap()
    };

    // first start: hashed (the verify pass that follows agrees with itself)
    let ix = Indexer::start_with(&vfs, Some(fake_hash));
    assert!(ix.wait_idle(Duration::from_secs(20)), "{:?}", ix.status());
    ix.stop();
    assert_eq!(hash("rot.bin").as_deref(), Some("h3-294"));

    // bit rot: other bytes, same length, mtime put back (the inode stays: same file rewritten)
    let p = root.join("rot.bin");
    let mtime = std::fs::metadata(&p).unwrap().modified().unwrap();
    std::fs::write(&p, "abd").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(mtime)
        .unwrap();

    // next start: the scan sees nothing (size/mtime/inode match) but the verify pass does
    let ix = Indexer::start_with(&vfs, Some(fake_hash));
    assert!(ix.wait_idle(Duration::from_secs(20)), "{:?}", ix.status());
    ix.stop();
    assert_eq!(
        hash("rot.bin").as_deref(),
        Some("h3-295"),
        "e2vu stores the disk's hash"
    );
    assert_eq!(
        hash("good.bin").as_deref(),
        Some("h3-294"),
        "matching files untouched"
    );
}

/// `scrub: 34%`: each run checks about a third of the bytes, least recently verified first, so
/// three equal files are covered one per run, none twice before all were checked once.
#[test]
fn scrub_checks_a_share_per_run_oldest_first() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("v");
    std::fs::create_dir_all(&root).unwrap();
    for n in ["a.bin", "b.bin", "c.bin"] {
        std::fs::write(root.join(n), "abc").unwrap();
    }
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {h}\n[/]\n  {r}\n  accs:\n    r: *\n  flags:\n    scrub: 34%\n",
        h = d.path().join("hist").display(),
        r = root.display(),
    );
    let cfg = fp_config::Config::from_str("t", &cfg).unwrap();
    let vfs = Vfs::new(&cfg);
    let db = vol_db_path(vfs.volumes().next().unwrap());
    let verified = || -> Vec<String> {
        let c = open_ro(&db).unwrap();
        let mut st = c
            .prepare("SELECT name FROM files WHERE verified IS NOT NULL ORDER BY name")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let start = || {
        let ix = Indexer::start_with(&vfs, Some(fake_hash));
        assert!(ix.wait_idle(Duration::from_secs(20)), "{:?}", ix.status());
        // the panel's view: plan, last run, coverage
        let sc = ix
            .status()
            .into_values()
            .next()
            .unwrap()
            .scrub
            .expect("scrub status");
        assert_eq!((sc.share, sc.files), (34, 3));
        let last = sc.last.expect("a run happened");
        assert_eq!((last.checked, last.mismatched), (1, 0));
        assert_eq!(sc.files_verified as usize, verified().len());
        ix.stop();
    };
    start();
    let first = verified();
    assert_eq!(first.len(), 1, "first run: a third of the bytes: {first:?}");
    start();
    let second = verified();
    assert_eq!(
        second.len(),
        2,
        "second run: one more, never-checked file: {second:?}"
    );
    assert!(second.contains(&first[0]));
    start();
    assert_eq!(
        verified().len(),
        3,
        "after three runs every file was checked once"
    );
}

/// `?dedupe`: duplicates found from the index (≥ 128 KiB; a unique file and a small duplicate
/// pair are not candidates), the first of a group kept, every other copy shared — or, on a
/// filesystem that cannot share (ext4, tmpfs), counted as skipped. Content never changes.
#[test]
fn dedupe_finds_duplicates_from_the_index() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("v");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let big: Vec<u8> = (0..(200u32 << 10)).map(|i| (i % 253) as u8).collect();
    for p in ["one.bin", "two.bin", "sub/three.bin"] {
        std::fs::write(root.join(p), &big).unwrap();
    }
    std::fs::write(root.join("unique.bin"), vec![7u8; 200 << 10]).unwrap();
    std::fs::write(root.join("s1"), "small").unwrap();
    std::fs::write(root.join("s2"), "small").unwrap();
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {h}\n[/]\n  {r}\n  accs:\n    r: *\n",
        h = d.path().join("hist").display(),
        r = root.display(),
    );
    let cfg = fp_config::Config::from_str("t", &cfg).unwrap();
    let vfs = Vfs::new(&cfg);
    let ix = Indexer::start_with(&vfs, Some(fake_hash));
    assert!(ix.wait_idle(Duration::from_secs(20)), "{:?}", ix.status());
    let st = ix.status().into_values().next().unwrap();
    let dup = st.duplicates.expect("estimated after hashing");
    assert_eq!(
        (dup.groups, dup.copies, dup.bytes),
        (1, 2, 2 * big.len() as u64)
    );

    ix.dedupe_now();
    assert!(ix.wait_idle(Duration::from_secs(20)), "{:?}", ix.status());
    let r = ix
        .status()
        .into_values()
        .next()
        .unwrap()
        .dedupe
        .expect("a run happened");
    assert_eq!(r.files_shared + r.skipped, 2, "{r:?}");
    assert_eq!(r.differed, 0);
    for p in ["one.bin", "two.bin", "sub/three.bin"] {
        assert_eq!(std::fs::read(root.join(p)).unwrap(), big, "{p} unchanged");
    }
    ix.stop();
}

/// The trigram name index (schema v7): an index that predates it is filled in batches, a rename
/// during the fill is not indexed twice, results are the same with or without it (escaped
/// `%`/`_` included), and an id reused after INSERT OR REPLACE does not trip the trigger.
#[test]
fn name_index_fill_and_same_results() {
    let d = tempfile::tempdir().unwrap();
    let c = open_rw(&d.path().join("fileparty-index.db")).unwrap();
    let names = [
        "Spotify export.zip",
        "spotify.txt",
        "100%_done.txt",
        "100x_done.txt",
        "a_b.txt",
        "axb.txt",
        "ünïcode Spötify.mp3",
        "short",
        "3d model.stl",
    ];
    for (i, n) in names.iter().enumerate() {
        c.execute(
            "INSERT INTO files (dir, name, size, mtime, ino) VALUES ('d', ?1, 1, 0, ?2)",
            rusqlite::params![n, i as i64],
        )
        .unwrap();
    }
    // as if these rows predate v7: the index is empty and the fill has not run
    c.execute_batch(
        "DELETE FROM files_fts; UPDATE files_fts_fill SET upto = (SELECT max(id) FROM files), done = 0;",
    )
    .unwrap();
    assert!(!crate::fts::ready(&c));
    // a rename during the fill: the trigger indexes it, the fill must skip it
    c.execute(
        "UPDATE files SET name = 'Spotify renamed.zip' WHERE id = 1",
        [],
    )
    .unwrap();
    while crate::fts::fill_batch(&c, 2).unwrap() {}
    assert!(crate::fts::ready(&c));
    let indexed: i64 = c
        .query_row("SELECT count(*) FROM files_fts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(indexed, names.len() as i64, "each row exactly once");

    let search = |q: &str, fts: bool, joined: bool| -> Option<Vec<String>> {
        let (w, params) = Query::parse(q).unwrap().to_sql_opts(crate::query::SqlOpts {
            via_dirs: true,
            fts,
            joined,
        });
        let mut bound: Vec<rusqlite::types::Value> = vec!["v".to_owned().into()];
        bound.extend(params);
        let from = if joined {
            let m = Query::parse(q).unwrap().name_match()?;
            bound.push(m.into());
            format!(
                "files_fts n CROSS JOIN files f ON f.id = n.rowid WHERE n.files_fts MATCH ?{} AND",
                bound.len()
            )
        } else {
            "files f WHERE".to_owned()
        };
        let mut st = c
            .prepare(&format!(
                "SELECT f.name FROM {from} ?1 IS NOT NULL AND {w} ORDER BY f.name"
            ))
            .unwrap();
        Some(
            st.query_map(rusqlite::params_from_iter(bound.iter()), |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap(),
        )
    };
    let run = |q: &str, fts: bool| search(q, fts, false).unwrap();
    for q in [
        "name like *spotify*",
        "name like *SPOT*",
        r#"name like "*100%_*""#,
        "name like *a_b*",
        "name like *pötify*",
        "name like *3d*",
        "name like *spo* and not name like *zip*",
        "name like *rename*",
        "name like *spo*ren* and name like *zip*",
        "name like *txt* and (name like *100* or name like *a_b*)",
        r#"name like "*a\"b*""#,
        "size > 0",
    ] {
        let (with, without) = (run(q, true), run(q, false));
        assert_eq!(with, without, "{q}");
        if let Some(joined) = search(q, true, true) {
            assert_eq!(joined, without, "through the name index: {q}");
        }
    }
    assert!(search("name like *txt* and size > 0", true, true).is_some());
    assert!(search("name like *txt* or size > 0", true, true).is_none());
    assert_eq!(
        run("name like *spotify*", true),
        ["Spotify renamed.zip", "spotify.txt"]
    );
    assert_eq!(run(r#"name like "*100%_*""#, true), ["100%_done.txt"]);
    // the pre-filter is really used for a 3+ character run, and not for a shorter one
    let (w, _) = Query::parse("name like *spot*")
        .unwrap()
        .to_sql_opts(crate::query::SqlOpts {
            via_dirs: true,
            fts: true,
            joined: false,
        });
    assert!(w.contains("files_fts"), "{w}");
    let (w, _) = Query::parse("name like *3d*")
        .unwrap()
        .to_sql_opts(crate::query::SqlOpts {
            via_dirs: true,
            fts: true,
            joined: false,
        });
    assert!(!w.contains("files_fts"), "{w}");

    // INSERT OR REPLACE drops the old row without the delete trigger; the max id is then
    // reused after a delete: the insert trigger must clear the stale entry, not fail
    c.execute(
        "INSERT OR REPLACE INTO files (dir, name, size, mtime, ino) VALUES ('d', 'short', 2, 0, 99)",
        [],
    )
    .unwrap();
    let max: i64 = c
        .query_row("SELECT max(id) FROM files", [], |r| r.get(0))
        .unwrap();
    c.execute("DELETE FROM files WHERE id = ?1", [max]).unwrap();
    c.execute(
        "INSERT INTO files (dir, name, size, mtime, ino) VALUES ('d', 'reused id.txt', 1, 0, 100)",
        [],
    )
    .unwrap();
    assert_eq!(run("name like *reused*", true), ["reused id.txt"]);
}
