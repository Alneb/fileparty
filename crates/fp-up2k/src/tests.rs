use super::*;
use fp_vfs::{Identity, Perms, VPath, Vfs};

struct T {
    d: tempfile::TempDir,
    vfs: Vfs,
    up: Up2k,
}

fn setup() -> T {
    setup_flags("")
}

/// `flags`: extra volume flags of `/`, e.g. `"keep_partial"`.
fn setup_flags(flags: &str) -> T {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("root")).unwrap();
    let flags = if flags.is_empty() {
        String::new()
    } else {
        format!("  flags:\n    {flags}\n")
    };
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {r}/hist\n[/]\n  {r}/root\n  accs:\n    rwmd: *\n{flags}",
        r = d.path().display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    T {
        vfs: Vfs::new(&cfg),
        d,
        up: Up2k::new(),
    }
}

impl T {
    fn folder(&self, vp: &str) -> Resolved {
        self.vfs
            .resolve(
                &VPath::parse(vp).unwrap(),
                &Identity::ANONYMOUS,
                Perms::WRITE,
            )
            .unwrap()
    }
    fn path(&self, rel: &str) -> PathBuf {
        self.d.path().join("root").join(rel)
    }
}

fn who() -> Uploader {
    Uploader {
        ip: "10.0.0.1".into(),
        user: Some("al".into()),
        may_delete: true,
        life: None,
    }
}

fn hashes(data: &[u8]) -> Vec<String> {
    let cs = chunk_size(data.len() as u64) as usize;
    data.chunks(cs)
        .map(|c| ChunkHash::of(c).as_str().to_owned())
        .collect()
}

fn hs(name: &str, data: &[u8]) -> Handshake {
    Handshake {
        name: name.into(),
        size: data.len() as u64,
        lmod: Some(1_700_000_000),
        hashes: hashes(data),
        replace: Replace::No,
    }
}

/// Deterministic, chunk-distinct content.
fn data(mib: usize, seed: u8) -> Vec<u8> {
    (0..mib << 20)
        .map(|i| ((i / 4096) as u8).wrapping_mul(31) ^ seed ^ (i >> 20) as u8)
        .collect()
}

/// POST the given chunk indices (consecutive) as one request.
fn post(t: &T, folder: &Resolved, r: &Reply, file: &[u8], idx: &[usize]) -> Result<Progress> {
    let cs = chunk_size(file.len() as u64) as usize;
    let all = hashes(file);
    let first = ChunkHash::parse(&all[idx[0]]).unwrap();
    let hdr = HashHeader {
        first,
        siblings: idx[1..].iter().map(|&i| all[i][..9].to_owned()).collect(),
    };
    let lo = idx[0] * cs;
    let hi = ((idx[idx.len() - 1] + 1) * cs).min(file.len());
    let lease = t.up.begin(
        folder,
        &Wark::parse(&r.wark).unwrap(),
        &hdr,
        None,
        (hi - lo) as u64,
    )?;
    let mut lease = lease;
    let f = lease.file(folder).unwrap();
    // feed in odd-sized pieces so chunk boundaries fall inside them
    let body = file[lo..hi].chunks(70_000).map(Ok::<_, io::Error>);
    lease.write(folder, &f, body)
}

fn db(t: &T) -> Connection {
    let vol = t.vfs.volumes().next().unwrap();
    fp_db::open_rw(&fp_db::vol_db_path(vol)).unwrap()
}

#[test]
fn upload_with_repeated_and_stitched_chunks() {
    let t = setup();
    let folder = t.folder("sub/dir");
    // [A][B][A][C]: 4 chunks, 3 unique
    let a = data(1, 1);
    let file = [a.clone(), data(1, 2), a, data(1, 3)].concat();
    let r = t.up.handshake(&folder, hs("x.bin", &file), &who()).unwrap();
    assert_eq!(r.purl, "/sub/dir/");
    assert_eq!(r.hash.len(), 3, "unique chunks, first occurrences");
    assert!(t.path("sub/dir/x.bin.PARTIAL").is_file());
    assert_eq!(
        std::fs::metadata(t.path("sub/dir/x.bin")).unwrap().len(),
        0,
        "name reserved"
    );

    // the second handshake resumes the same upload
    let r2 = t.up.handshake(&folder, hs("x.bin", &file), &who()).unwrap();
    assert_eq!(r, r2);

    // chunks 0,1 stitched; then 3 (2 is a repeat of 0)
    assert_eq!(
        post(&t, &folder, &r, &file, &[0, 1]).unwrap(),
        Progress::Left(1)
    );
    let again = post(&t, &folder, &r, &file, &[0]).unwrap_err();
    assert!(again.to_string().contains("already got that"), "{again}");
    assert_eq!(post(&t, &folder, &r, &file, &[3]).unwrap(), Progress::Done);

    let got = std::fs::read(t.path("sub/dir/x.bin")).unwrap();
    assert!(got == file, "content, including the repeated chunk");
    assert!(!t.path("sub/dir/x.bin.PARTIAL").exists());
    let m = std::fs::metadata(t.path("sub/dir/x.bin")).unwrap();
    assert_eq!(std::os::unix::fs::MetadataExt::mtime(&m), 1_700_000_000);

    let c = db(&t);
    let (h, by): (String, String) = c
        .query_row(
            "SELECT hash, up_by FROM files WHERE dir = 'sub/dir' AND name = 'x.bin'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((h.as_str(), by.as_str()), (r.wark.as_str(), "al"));
    let n: i64 = c
        .query_row("SELECT count(*) FROM uploads", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0, "no longer pending");
}

#[test]
fn dedup_copies_and_checks_the_disk() {
    let t = setup();
    let folder = t.folder("");
    let file = data(2, 9);
    let r = t.up.handshake(&folder, hs("a.bin", &file), &who()).unwrap();
    post(&t, &folder, &r, &file, &[0, 1]).unwrap();

    // same content, other name: copied, nothing to send
    let r =
        t.up.handshake(&t.folder("other"), hs("b.bin", &file), &who())
            .unwrap();
    assert!(r.hash.is_empty());
    assert!(std::fs::read(t.path("other/b.bin")).unwrap() == file);
    // same content, same name: already there
    let r = t.up.handshake(&folder, hs("a.bin", &file), &who()).unwrap();
    assert!(r.hash.is_empty() && r.name == "a.bin");

    // edit both copies in place (same size): the index is stale, so no dedup from them
    for p in ["a.bin", "other/b.bin"] {
        let mut f2 = file.clone();
        f2[0] ^= 1;
        std::fs::write(t.path(p), f2).unwrap();
    }
    let r =
        t.up.handshake(&t.folder("third"), hs("c.bin", &file), &who())
            .unwrap();
    assert_eq!(r.hash.len(), 2, "must be uploaded for real");
}

/// A dedup copy uses disk like an upload, so it obeys the volume's `df` (free-space floor).
#[test]
fn dedup_obeys_the_free_space_floor() {
    let t = setup();
    let file = data(1, 3);
    let r =
        t.up.handshake(&t.folder(""), hs("a.bin", &file), &who())
            .unwrap();
    post(&t, &t.folder(""), &r, &file, &[0]).unwrap();

    // the same volume with a floor no disk can meet (1 EiB), on the same index
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {r}/hist\n[/]\n  {r}/root\n  accs:\n    rwmd: *\n  flags:\n    df: 1048576t\n",
        r = t.d.path().display()
    );
    let vfs = Vfs::new(&fp_config::Config::from_str("t.conf", &cfg).unwrap());
    let folder = vfs
        .resolve(
            &VPath::parse("other").unwrap(),
            &Identity::ANONYMOUS,
            Perms::WRITE,
        )
        .unwrap();
    let e =
        t.up.handshake(&folder, hs("b.bin", &file), &who())
            .unwrap_err();
    assert!(matches!(e, Up2kError::Full(_)), "{e:?}");
    assert!(!t.path("other/b.bin").exists(), "no copy, no placeholder");
}

#[test]
fn names_collide_or_replace() {
    let t = setup();
    let folder = t.folder("");
    std::fs::write(t.path("n.txt"), "old").unwrap();
    let file = b"new content".to_vec();
    let r = t.up.handshake(&folder, hs("n.txt", &file), &who()).unwrap();
    assert!(
        r.name.starts_with("n-") && r.name.ends_with(".txt"),
        "{}",
        r.name
    );
    // the client keeps sending its own name: still the same upload
    let r2 = t.up.handshake(&folder, hs("n.txt", &file), &who()).unwrap();
    assert_eq!(r.name, r2.name);
    post(&t, &folder, &r, &file, &[0]).unwrap();
    assert_eq!(std::fs::read(t.path("n.txt")).unwrap(), b"old");

    let other = b"other content".to_vec();
    let mut h = hs("n.txt", &other);
    h.replace = Replace::Always;
    let mut nodel = who();
    nodel.may_delete = false;
    let r = t.up.handshake(&folder, h.clone(), &nodel).unwrap();
    assert_ne!(r.name, "n.txt", "replacing needs delete permission");
    let mut h2 = hs("n.txt", b"third one");
    h2.replace = Replace::Always;
    let r = t.up.handshake(&folder, h2, &who()).unwrap();
    assert_eq!(r.name, "n.txt");
    post(&t, &folder, &r, b"third one", &[0]).unwrap();
    assert_eq!(std::fs::read(t.path("n.txt")).unwrap(), b"third one");

    let mut h3 = hs("n.txt", b"fourth");
    h3.replace = Replace::Skip;
    let e = t.up.handshake(&folder, h3, &who()).unwrap_err();
    assert!(matches!(e, Up2kError::Conflict(_)), "{e}");
}

#[test]
fn empty_files_and_bad_handshakes() {
    let t = setup();
    let folder = t.folder("");
    let r = t.up.handshake(&folder, hs("empty", b""), &who()).unwrap();
    assert!(r.hash.is_empty() && r.wark.starts_with('#'));
    assert_eq!(std::fs::metadata(t.path("empty")).unwrap().len(), 0);

    for bad in ["a/b", "..", "", "x\0y"] {
        assert!(
            t.up.handshake(&folder, hs(bad, b"x"), &who()).is_err(),
            "{bad:?}"
        );
    }
    let mut h = hs("x", b"abc");
    h.hashes.push(h.hashes[0].clone());
    let e = t.up.handshake(&folder, h, &who()).unwrap_err();
    assert!(
        e.to_string().contains("chunks"),
        "chunk list must fit the size: {e}"
    );
    let mut h = hs("x", b"abc");
    h.hashes[0] = "nope".into();
    assert!(t.up.handshake(&folder, h, &who()).is_err());
}

#[test]
fn chunk_posts_are_checked() {
    let t = setup();
    let folder = t.folder("");
    let file = [data(1, 4), data(1, 5), data(1, 6)].concat();
    let r = t.up.handshake(&folder, hs("c.bin", &file), &who()).unwrap();
    let wark = Wark::parse(&r.wark).unwrap();
    let all = hashes(&file);
    let h0 = HashHeader {
        first: ChunkHash::parse(&all[0]).unwrap(),
        siblings: vec![],
    };

    // wrong content-length: refused before anything is written
    let e = t.up.begin(&folder, &wark, &h0, None, 5).err().unwrap();
    assert!(e.to_string().contains("content-length"), "{e}");
    // stitching 0 and 2 leaves a gap
    let gap = HashHeader {
        first: ChunkHash::parse(&all[1]).unwrap(),
        siblings: vec![all[0][..9].to_owned()],
    };
    assert!(t.up.begin(&folder, &wark, &gap, None, 2 << 20).is_err());
    // a chunk being written cannot be taken twice; dropping the lease frees it
    let lease = t.up.begin(&folder, &wark, &h0, None, 1 << 20).unwrap();
    let e =
        t.up.begin(&folder, &wark, &h0, None, 1 << 20)
            .err()
            .unwrap();
    assert!(e.to_string().contains("already being written"), "{e}");
    drop(lease);
    assert!(t.up.begin(&folder, &wark, &h0, None, 1 << 20).is_ok());

    // corrupted data: refused, chunk still needed
    let mut lease = t.up.begin(&folder, &wark, &h0, None, 1 << 20).unwrap();
    let f = lease.file(&folder).unwrap();
    let junk = vec![0u8; 1 << 20];
    let e = lease
        .write(&folder, &f, std::iter::once(Ok::<_, io::Error>(&junk[..])))
        .unwrap_err();
    assert!(e.to_string().contains("corrupted"), "{e}");
    let r2 = t.up.handshake(&folder, hs("c.bin", &file), &who()).unwrap();
    assert_eq!(r2.hash.len(), 3);
    // short body
    let lease = t.up.begin(&folder, &wark, &h0, None, 1 << 20).unwrap();
    let e = lease
        .write(
            &folder,
            &f,
            std::iter::once(Ok::<_, io::Error>(&file[..1000])),
        )
        .unwrap_err();
    assert!(e.to_string().contains("disconnected"), "{e}");
    // unknown wark, or the wrong folder
    let other = Wark::from_hashes(1, &[]);
    assert!(t.up.begin(&folder, &other, &h0, None, 1 << 20).is_err());
    assert!(
        t.up.begin(&t.folder("elsewhere"), &wark, &h0, None, 1 << 20)
            .is_err()
    );
}

#[test]
fn subchunks_assemble_one_chunk() {
    let t = setup();
    let folder = t.folder("");
    let file = data(1, 7);
    let r = t.up.handshake(&folder, hs("s.bin", &file), &who()).unwrap();
    let wark = Wark::parse(&r.wark).unwrap();
    let h0 = HashHeader {
        first: ChunkHash::parse(&hashes(&file)[0]).unwrap(),
        siblings: vec![],
    };
    let f = std::fs::OpenOptions::new()
        .write(true)
        .read(true)
        .open(t.path("s.bin.PARTIAL"))
        .unwrap();
    let piece = 300_000usize;
    let mut ofs = 0;
    let mut last = Progress::Left(1);
    while ofs < file.len() {
        let end = (ofs + piece).min(file.len());
        // a wrong resume point is refused
        if ofs > 0 {
            assert!(
                t.up.begin(
                    &folder,
                    &wark,
                    &h0,
                    Some(ofs as u64 + 1),
                    (end - ofs) as u64
                )
                .is_err()
            );
            // ...which resets the chunk: start over from 0 like a client would
            ofs = 0;
            continue;
        }
        let lease =
            t.up.begin(&folder, &wark, &h0, Some(ofs as u64), (end - ofs) as u64)
                .unwrap();
        last = lease
            .write(
                &folder,
                &f,
                std::iter::once(Ok::<_, io::Error>(&file[ofs..end])),
            )
            .unwrap();
        ofs = end;
        break;
    }
    assert_eq!(
        last,
        Progress::Left(1),
        "first piece in, chunk not complete"
    );
    while ofs < file.len() {
        let end = (ofs + piece).min(file.len());
        let lease =
            t.up.begin(&folder, &wark, &h0, Some(ofs as u64), (end - ofs) as u64)
                .unwrap();
        last = lease
            .write(
                &folder,
                &f,
                std::iter::once(Ok::<_, io::Error>(&file[ofs..end])),
            )
            .unwrap();
        ofs = end;
    }
    assert_eq!(last, Progress::Done);
    assert!(std::fs::read(t.path("s.bin")).unwrap() == file);
}

#[test]
fn unfinished_uploads_survive_a_restart() {
    let t = setup();
    let folder = t.folder("d");
    let file = [data(1, 8), data(1, 9)].concat();
    let r = t.up.handshake(&folder, hs("r.bin", &file), &who()).unwrap();
    post(&t, &folder, &r, &file, &[0]).unwrap();

    // a new registry (server restart) picks the upload up from the index
    let up2 = Up2k::new();
    let t2 = T {
        d: tempfile::tempdir().unwrap(),
        vfs: Vfs::new(&{
            let cfg = format!(
                "[global]\n  e2ds\n  hist: {r}/hist\n[/]\n  {r}/root\n  accs:\n    rwmd: *\n",
                r = t.d.path().display()
            );
            fp_config::Config::from_str("t.conf", &cfg).unwrap()
        }),
        up: up2,
    };
    let folder2 = t2.folder("d");
    let r2 = t2
        .up
        .handshake(&folder2, hs("r.bin", &file), &who())
        .unwrap();
    assert_eq!(r2.name, "r.bin");
    assert!(!r2.hash.is_empty() && r2.hash.len() <= 2, "{:?}", r2.hash);
    for h in &r2.hash {
        let i = hashes(&file).iter().position(|x| x == h).unwrap();
        // post through the restarted registry, writing into the original tree
        let cs = 1 << 20;
        let lease = t2
            .up
            .begin(
                &folder2,
                &Wark::parse(&r2.wark).unwrap(),
                &HashHeader {
                    first: ChunkHash::parse(h).unwrap(),
                    siblings: vec![],
                },
                None,
                cs,
            )
            .unwrap();
        let f = std::fs::OpenOptions::new()
            .write(true)
            .read(true)
            .open(t.path("d/r.bin.PARTIAL"))
            .unwrap();
        lease
            .write(
                &folder2,
                &f,
                std::iter::once(Ok::<_, io::Error>(
                    &file[i * (cs as usize)..(i + 1) * cs as usize],
                )),
            )
            .unwrap();
    }
    assert!(std::fs::read(t.path("d/r.bin")).unwrap() == file);
}

#[test]
fn store_writes_atomically_and_feeds_dedup() {
    let t = setup();
    let folder = t.folder("put");
    let file = [data(1, 11), data(1, 12)].concat();
    let req = StoreReq {
        name: "p.bin",
        replace: Replace::No,
        size: Some(file.len() as u64),
        lmod: None,
    };
    let st =
        t.up.store(
            &folder,
            &req,
            &who(),
            file.chunks(100_000).map(Ok::<_, io::Error>),
        )
        .unwrap();
    assert_eq!((st.name.as_str(), st.size), ("p.bin", file.len() as u64));
    assert!(std::fs::read(t.path("put/p.bin")).unwrap() == file);
    assert_eq!(st.sha_hex56().len(), 56);

    // its wark is in the index: an up2k upload of the same bytes is a copy
    let r =
        t.up.handshake(&t.folder("u"), hs("q.bin", &file), &who())
            .unwrap();
    assert!(r.hash.is_empty(), "deduped from the PUT");

    // a short body leaves nothing behind (no file, no partial, the name free again)
    let req = StoreReq {
        name: "short.bin",
        replace: Replace::No,
        size: Some(10),
        lmod: None,
    };
    let e =
        t.up.store(
            &folder,
            &req,
            &who(),
            std::iter::once(Ok::<_, io::Error>(&b"abc"[..])),
        )
        .unwrap_err();
    assert!(e.to_string().contains("content-length"), "{e}");
    let names: Vec<_> = std::fs::read_dir(t.path("put"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["p.bin"]);

    // same name again without replace: renamed, the first kept
    let req = StoreReq {
        name: "p.bin",
        replace: Replace::No,
        size: None,
        lmod: Some(1_600_000_000),
    };
    let st =
        t.up.store(
            &folder,
            &req,
            &who(),
            std::iter::once(Ok::<_, io::Error>(&b"v2"[..])),
        )
        .unwrap();
    assert_ne!(st.name, "p.bin");
    assert!(std::fs::read(t.path("put/p.bin")).unwrap() == file);
}

// ---- move, copy, delete, unpost ----

/// Two volumes: `/` and `/other`, whose root is physically inside `/`'s (at `nested`).
fn setup2() -> T {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("root/nested")).unwrap();
    let cfg = format!(
        "[global]\n  e2ds\n  hist: {r}/hist\n[/]\n  {r}/root\n  accs:\n    rwmd: *\n\
         [/other]\n  {r}/root/nested\n  accs:\n    rwmd: *\n",
        r = d.path().display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    T {
        vfs: Vfs::new(&cfg),
        d,
        up: Up2k::new(),
    }
}

impl T {
    /// Store `body` as `folder/name` (in `/`) through the up2k-hashing path; returns the wark.
    fn put(&self, folder: &str, name: &str, body: &[u8]) -> String {
        let req = StoreReq {
            name,
            replace: Replace::No,
            size: Some(body.len() as u64),
            lmod: Some(1_700_000_000),
        };
        self.up
            .store(
                &self.folder(folder),
                &req,
                &who(),
                std::iter::once(Ok::<_, io::Error>(body)),
            )
            .unwrap();
        self.row_hash(&self.vol(""), folder, name).unwrap()
    }
    fn vol(&self, vp: &str) -> Connection {
        let vol = self.vfs.volumes().find(|v| v.vpath.as_str() == vp).unwrap();
        fp_db::open_rw(&fp_db::vol_db_path(vol)).unwrap()
    }
    fn row_hash(&self, c: &Connection, dir: &str, name: &str) -> Option<String> {
        fp_db::uploads::get_file(c, dir, name).unwrap()?.hash
    }
}

#[test]
fn move_keeps_the_index_and_never_replaces() {
    let t = setup2();
    let w = t.put("a", "f.txt", b"hello");
    t.put("a/deep", "g.txt", b"world");

    // a file within the volume: the row follows with its hash
    t.up.mv(
        &t.vfs,
        &t.folder("a/f.txt"),
        &t.folder("b/f2.txt"),
        Existing::Refuse,
    )
    .unwrap();
    assert!(t.path("b/f2.txt").is_file() && !t.path("a/f.txt").exists());
    let c = t.vol("");
    assert_eq!(t.row_hash(&c, "b", "f2.txt").as_deref(), Some(w.as_str()));
    assert_eq!(t.row_hash(&c, "a", "f.txt"), None);

    // never over an existing file
    t.put("b", "x.txt", b"x");
    let e =
        t.up.mv(
            &t.vfs,
            &t.folder("b/x.txt"),
            &t.folder("b/f2.txt"),
            Existing::Refuse,
        )
        .unwrap_err();
    assert!(e.to_string().contains("target file exists"), "{e}");
    assert_eq!(std::fs::read(t.path("b/f2.txt")).unwrap(), b"hello");

    // a folder moves in one rename, rows and all
    t.up.mv(&t.vfs, &t.folder("a"), &t.folder("c/a2"), Existing::Refuse)
        .unwrap();
    assert!(t.path("c/a2/deep/g.txt").is_file());
    assert!(t.row_hash(&c, "c/a2/deep", "g.txt").is_some());
    assert!(t.row_hash(&c, "a/deep", "g.txt").is_none());

    // refused: into itself, a mountpoint, a folder holding another volume
    let e =
        t.up.mv(
            &t.vfs,
            &t.folder("c"),
            &t.folder("c/a2/z"),
            Existing::Refuse,
        )
        .unwrap_err();
    assert!(e.to_string().contains("parent into subfolder"), "{e}");
    let e =
        t.up.mv(&t.vfs, &t.folder("other"), &t.folder("z"), Existing::Refuse)
            .unwrap_err();
    assert!(e.to_string().contains("mountpoint"), "{e}");
    let e =
        t.up.mv(&t.vfs, &t.folder(""), &t.folder("z"), Existing::Refuse)
            .unwrap_err();
    assert!(e.to_string().contains("mountpoint"), "{e}");
}

#[test]
fn move_and_copy_carry_rows_to_another_volume() {
    let t = setup2();
    let w = t.put("a", "f.txt", b"hello");
    t.up.mv(
        &t.vfs,
        &t.folder("a/f.txt"),
        &t.folder("other/in/f.txt"),
        Existing::Refuse,
    )
    .unwrap();
    assert!(t.path("nested/in/f.txt").is_file());
    assert_eq!(t.row_hash(&t.vol(""), "a", "f.txt"), None);
    let o = t.vol("other");
    assert_eq!(t.row_hash(&o, "in", "f.txt").as_deref(), Some(w.as_str()));

    // copy a folder (walked in vpath space): files and hashes both sides
    let w2 = t.put("src/sub", "g.txt", b"world");
    t.put("src", "h.txt", b"!");
    let n =
        t.up.cp(
            &t.vfs,
            &Identity::ANONYMOUS,
            &VPath::parse("src").unwrap(),
            &t.folder("src"),
            &t.folder("other/copy"),
            Existing::Refuse,
        )
        .unwrap();
    assert_eq!(n, 2);
    assert_eq!(
        std::fs::read(t.path("nested/copy/sub/g.txt")).unwrap(),
        b"world"
    );
    assert!(t.path("src/sub/g.txt").is_file(), "the source stays");
    assert_eq!(
        t.row_hash(&o, "copy/sub", "g.txt").as_deref(),
        Some(w2.as_str())
    );
    let e =
        t.up.cp(
            &t.vfs,
            &Identity::ANONYMOUS,
            &VPath::parse("src").unwrap(),
            &t.folder("src"),
            &t.folder("other/copy"),
            Existing::Refuse,
        )
        .unwrap_err();
    assert!(e.to_string().contains("target file exists"), "{e}");
}

#[test]
fn replacing_moves_and_copies() {
    let t = setup2();
    t.put("a", "f.txt", b"new");
    t.put("b", "f.txt", b"old");
    let o = t.vol("");
    // a file over a file: renamed into place, the index row follows
    t.up.mv(
        &t.vfs,
        &t.folder("a/f.txt"),
        &t.folder("b/f.txt"),
        Existing::Replace,
    )
    .unwrap();
    assert_eq!(std::fs::read(t.path("b/f.txt")).unwrap(), b"new");
    assert!(!t.path("a/f.txt").exists());
    assert!(t.row_hash(&o, "b", "f.txt").is_some());
    assert!(t.row_hash(&o, "a", "f.txt").is_none());
    // a copy over a file
    t.put("c", "g.txt", b"copied");
    t.up.cp(
        &t.vfs,
        &Identity::ANONYMOUS,
        &VPath::parse("c/g.txt").unwrap(),
        &t.folder("c/g.txt"),
        &t.folder("b/f.txt"),
        Existing::Replace,
    )
    .unwrap();
    assert_eq!(std::fs::read(t.path("b/f.txt")).unwrap(), b"copied");
    // a folder over a folder: the old one is deleted first, none of its files survive
    t.put("d", "only-in-d.txt", b"x");
    t.up.mv(&t.vfs, &t.folder("c"), &t.folder("d"), Existing::Replace)
        .unwrap();
    assert!(t.path("d/g.txt").is_file());
    assert!(!t.path("d/only-in-d.txt").exists());
    // never onto the source itself or a folder holding it
    t.put("e/sub", "h.txt", b"h");
    for dst in ["e/sub/h.txt", "e"] {
        let e =
            t.up.mv(
                &t.vfs,
                &t.folder("e/sub/h.txt"),
                &t.folder(dst),
                Existing::Replace,
            )
            .unwrap_err();
        let m = e.to_string();
        assert!(
            m.contains("holds it") || m.contains("into subfolder"),
            "{dst}: {m}"
        );
    }
    assert!(t.path("e/sub/h.txt").is_file());
}

#[test]
fn delete_counts_limits_and_spares_other_volumes() {
    let t = setup2();
    for i in 0..5 {
        t.put("d/x", &format!("{i}.txt"), b"z");
    }
    t.put("d", "top.txt", b"z");
    let mut lim = Some(3);
    let r = t.up.delete(&t.vfs, &t.folder("d"), &mut lim).unwrap();
    assert_eq!((r.files, lim), (3, Some(0)));
    assert!(t.path("d").is_dir(), "files beyond the limit stay");
    let mut lim = None;
    let r = t.up.delete(&t.vfs, &t.folder("d"), &mut lim).unwrap();
    assert_eq!((r.files, r.dirs, r.dirs_left), (3, 2, 0));
    assert_eq!(r.message(), "deleted 3 files (and 2/2 folders)");
    assert!(!t.path("d").exists());
    let c = t.vol("");
    let left: i64 = c
        .query_row("SELECT count(*) FROM files WHERE dir LIKE 'd%'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(left, 0);

    // the root holds /other physically: refused, nothing touched
    t.put("", "keep.txt", b"k");
    let e = t.up.delete(&t.vfs, &t.folder(""), &mut None).unwrap_err();
    assert!(e.to_string().contains("mountpoint"), "{e}");
    std::fs::create_dir_all(t.path("nested/inner")).unwrap();
    let e =
        t.up.delete(&t.vfs, &t.folder("other"), &mut None)
            .unwrap_err();
    assert!(e.to_string().contains("mountpoint"), "{e}");
}

#[test]
fn unpost_only_own_recent_files() {
    let t = setup2();
    t.put("u", "mine.txt", b"m");
    let day = Duration::from_secs(86400);
    let stranger = Uploader {
        ip: "10.9.9.9".into(),
        user: None,
        may_delete: false,
        life: None,
    };
    let e =
        t.up.unpost(&t.folder("u/mine.txt"), &stranger, day)
            .unwrap_err();
    assert!(e.to_string().contains("not uploaded by"), "{e}");
    t.put("u", "old.txt", b"o");
    t.vol("")
        .execute(
            "UPDATE files SET up_at = up_at - 7200 WHERE name = 'old.txt'",
            [],
        )
        .unwrap();
    let e =
        t.up.unpost(&t.folder("u/old.txt"), &who(), Duration::from_secs(3600))
            .unwrap_err();
    assert!(e.to_string().contains("too long ago"), "{e}");
    assert!(t.path("u/old.txt").exists());
    t.up.unpost(&t.folder("u/mine.txt"), &who(), day).unwrap();
    assert!(!t.path("u/mine.txt").exists());
    let e = t.up.unpost(&t.folder("u"), &who(), day).unwrap_err();
    assert!(
        e.to_string().contains("not found") || e.to_string().contains("folders"),
        "{e}"
    );

    // an unfinished upload is cancelled, partial and all
    let file = data(2, 5);
    let r =
        t.up.handshake(&t.folder("u"), hs("big.bin", &file), &who())
            .unwrap();
    assert!(!r.hash.is_empty());
    t.up.unpost(&t.folder("u/big.bin"), &who(), day).unwrap();
    assert!(!t.path("u/big.bin").exists() && !t.path("u/big.bin.PARTIAL").exists());
    assert!(t.up.unfinished().is_empty());
}

#[test]
fn abandoned_uploads_expire() {
    // default: everything goes, partial with data included
    assert_eq!(expire_leftovers(""), Vec::<String>::new());
    // `keep_partial` keeps the one holding data (the empty one goes regardless)
    assert_eq!(expire_leftovers("keep_partial"), ["b.bin.PARTIAL"]);
    assert_eq!(expire_leftovers("-rm_partial"), ["b.bin.PARTIAL"]);
}

/// Two abandoned uploads (one never sent a chunk, one got half its data) expire after a restart;
/// returns the names left in their folder.
fn expire_leftovers(flags: &str) -> Vec<String> {
    let t = setup_flags(flags);
    let folder = t.folder("x");
    let a = data(2, 21);
    let b = data(2, 22);
    t.up.handshake(&folder, hs("a.bin", &a), &who()).unwrap();
    let rb = t.up.handshake(&folder, hs("b.bin", &b), &who()).unwrap();
    assert_eq!(post(&t, &folder, &rb, &b, &[0]).unwrap(), Progress::Left(1));

    // recent activity: nothing expires
    assert_eq!(t.up.expire(&t.vfs, Duration::from_secs(3600)), 0);
    assert_eq!(t.up.unfinished().len(), 2);

    // after a restart (a fresh registry loads both from the index), idle long enough
    let fresh = Up2k::new();
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(fresh.expire(&t.vfs, Duration::ZERO), 2);
    assert!(fresh.unfinished().is_empty());
    let n: i64 = db(&t)
        .query_row("SELECT count(*) FROM uploads", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
    let mut names: Vec<String> = std::fs::read_dir(t.path("x"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Replacing never removes the old file before the new one is complete: an abandoned or
/// failed upload leaves it as it was (upstream, and this port before session 003, deleted it
/// at the handshake / before the PUT body arrived).
#[test]
fn replace_keeps_the_old_file_until_done() {
    let mut t = setup();
    let folder = t.folder("r");
    std::fs::create_dir_all(t.path("r")).unwrap();
    std::fs::write(t.path("r/doc.txt"), "old").unwrap();
    std::fs::write(t.path("r/empty.txt"), "").unwrap();

    // up2k: the handshake reserves nothing over the old file
    let new = data(2, 31);
    let mut h = hs("doc.txt", &new);
    h.replace = Replace::Always;
    let r = t.up.handshake(&folder, h, &who()).unwrap();
    assert_eq!(r.name, "doc.txt");
    assert_eq!(std::fs::read(t.path("r/doc.txt")).unwrap(), b"old");
    assert_eq!(
        post(&t, &folder, &r, &new, &[0]).unwrap(),
        Progress::Left(1)
    );
    assert_eq!(std::fs::read(t.path("r/doc.txt")).unwrap(), b"old");

    // an (already empty) file replaced by an upload that is then abandoned
    let other = data(2, 32);
    let mut h = hs("empty.txt", &other);
    h.replace = Replace::Always;
    t.up.handshake(&folder, h, &who()).unwrap();

    // abandoned, across a restart: both old files stay, only the partials go
    let fresh = Up2k::new();
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(fresh.expire(&t.vfs, Duration::ZERO), 2);
    assert_eq!(std::fs::read(t.path("r/doc.txt")).unwrap(), b"old");
    assert!(
        t.path("r/empty.txt").is_file(),
        "an empty file being replaced is not ours to drop"
    );
    let left: Vec<String> = std::fs::read_dir(t.path("r"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".PARTIAL"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    t.up = fresh; // the restarted server

    // a completed up2k replace swaps the content
    let mut h = hs("doc.txt", &new);
    h.replace = Replace::Always;
    let r = t.up.handshake(&folder, h, &who()).unwrap();
    let all = hashes(&new);
    let missing: Vec<usize> = (0..all.len())
        .filter(|i| r.hash.contains(&all[*i]))
        .collect();
    assert!(!missing.is_empty());
    for i in missing {
        post(&t, &folder, &r, &new, &[i]).unwrap();
    }
    assert!(std::fs::read(t.path("r/doc.txt")).unwrap() == new);

    // an empty upload replacing a file
    let mut h = hs("doc.txt", b"");
    h.replace = Replace::Always;
    let r = t.up.handshake(&folder, h, &who()).unwrap();
    assert_eq!(r.name, "doc.txt");
    assert_eq!(std::fs::metadata(t.path("r/doc.txt")).unwrap().len(), 0);

    // PUT (store): a short body leaves the old file; a whole one replaces it
    std::fs::write(t.path("r/put.txt"), "old put").unwrap();
    let req = StoreReq {
        name: "put.txt",
        replace: Replace::Always,
        size: Some(100),
        lmod: None,
    };
    let e = t.up.store(
        &folder,
        &req,
        &who(),
        [Ok::<_, io::Error>(b"short")].into_iter(),
    );
    assert!(e.is_err());
    assert_eq!(std::fs::read(t.path("r/put.txt")).unwrap(), b"old put");
    let req = StoreReq {
        name: "put.txt",
        replace: Replace::Always,
        size: Some(7),
        lmod: None,
    };
    let st =
        t.up.store(
            &folder,
            &req,
            &who(),
            [Ok::<_, io::Error>(b"new put")].into_iter(),
        )
        .unwrap();
    assert_eq!(st.name, "put.txt");
    assert_eq!(std::fs::read(t.path("r/put.txt")).unwrap(), b"new put");
}

fn expect_err<T: std::fmt::Debug>(r: Result<T>, text: &str) -> Up2kError {
    let e = r.unwrap_err();
    assert_eq!(e.to_string(), text, "{e:?}");
    e
}

/// `maxn` counts new files (uploads and dedup copies), never a resumed upload.
#[test]
fn per_client_limits_count_new_files_only() {
    let t = setup_flags("maxn: 2,600");
    let folder = t.folder("");
    let file = data(2, 21);
    let r = t.up.handshake(&folder, hs("a.bin", &file), &who()).unwrap();
    // resumed: the same handshake again, then its chunks
    let r2 = t.up.handshake(&folder, hs("a.bin", &file), &who()).unwrap();
    assert_eq!(r.wark, r2.wark);
    post(&t, &folder, &r, &file, &[0, 1]).unwrap();
    // a dedup copy is the second new file
    let r =
        t.up.handshake(&t.folder("x"), hs("b.bin", &file), &who())
            .unwrap();
    assert!(r.hash.is_empty());
    let e = expect_err(
        t.up.handshake(&folder, hs("c.bin", &data(1, 22)), &who()),
        "too many uploads",
    );
    assert!(matches!(e, Up2kError::TooMany(_)));
    // another client is not affected
    let other = Uploader {
        ip: "10.0.0.2".into(),
        ..who()
    };
    t.up.handshake(&folder, hs("c.bin", &data(1, 22)), &other)
        .unwrap();
}

/// `vmaxb` counts the index totals plus unfinished uploads, for uploads, dedup copies and
/// whole-file writes alike.
#[test]
fn volume_quota_counts_the_index_and_unfinished_uploads() {
    let t = setup_flags("vmaxb: 3m");
    let folder = t.folder("");
    let file = data(2, 31);
    let r = t.up.handshake(&folder, hs("a.bin", &file), &who()).unwrap();
    post(&t, &folder, &r, &file, &[0, 1]).unwrap();
    // 2 MiB indexed: another 2 MiB does not fit, as an upload or as a copy
    expect_err(
        t.up.handshake(&folder, hs("b.bin", &data(2, 32)), &who()),
        "volume has exceeded max size",
    );
    expect_err(
        t.up.handshake(&t.folder("x"), hs("copy.bin", &file), &who()),
        "volume has exceeded max size",
    );
    assert!(!t.path("x/copy.bin").exists(), "no copy, no placeholder");
    // 1 MiB fits; while it is unfinished it counts, so not one more byte fits
    t.up.handshake(&folder, hs("c.bin", &data(1, 33)), &who())
        .unwrap();
    let req = StoreReq {
        name: "p.txt",
        replace: Replace::No,
        size: None,
        lmod: None,
    };
    expect_err(
        t.up.store(
            &folder,
            &req,
            &who(),
            [Ok::<_, io::Error>(b"x")].into_iter(),
        ),
        "volume has exceeded max size",
    );
    assert!(!t.path("p.txt").exists());
}

/// `sz`: a body of unknown size is cut off at the first byte past the maximum, and checked
/// against the minimum once complete; a known size is refused before anything is written.
#[test]
fn store_enforces_the_size_range_while_streaming() {
    let t = setup_flags("sz: 1-1m");
    let folder = t.folder("");
    let big = data(2, 41);
    let req = |size| StoreReq {
        name: "s.bin",
        replace: Replace::No,
        size,
        lmod: None,
    };
    let fed = std::cell::Cell::new(0usize);
    let body = big.chunks(64 << 10).map(|c| {
        fed.set(fed.get() + c.len());
        Ok::<_, io::Error>(c)
    });
    expect_err(
        t.up.store(&folder, &req(None), &who(), body),
        "file too big",
    );
    assert!(fed.get() < big.len(), "stopped reading early");
    expect_err(
        t.up.store(
            &folder,
            &req(Some(2 << 20)),
            &who(),
            std::iter::empty::<io::Result<&[u8]>>(),
        ),
        "file too big",
    );
    expect_err(
        t.up.store(
            &folder,
            &req(None),
            &who(),
            std::iter::empty::<io::Result<&[u8]>>(),
        ),
        "file too small",
    );
    assert!(
        std::fs::read_dir(t.path("")).unwrap().all(|e| {
            let n = e.unwrap().file_name();
            n == "hist" || n == ".hist"
        }),
        "nothing left behind"
    );
    t.up.store(
        &folder,
        &req(None),
        &who(),
        [Ok::<_, io::Error>(&big[..1000])].into_iter(),
    )
    .unwrap();
}

/// `cargo test --release -p fp-up2k -- --ignored sha512_speed --nocapture`: chunk hashing
/// throughput of the SHA-512 implementations available (sha2, ring, OpenSSL: the one we use).
#[test]
#[ignore]
fn sha512_speed() {
    use sha2::Digest;
    let data = vec![7u8; 256 << 20];
    let t = std::time::Instant::now();
    let a = sha2::Sha512::digest(&data);
    let sha2_mbs = 256.0 * 1.048576 / t.elapsed().as_secs_f64();
    let t = std::time::Instant::now();
    let b = ring::digest::digest(&ring::digest::SHA512, &data);
    let ring_mbs = 256.0 * 1.048576 / t.elapsed().as_secs_f64();
    let t = std::time::Instant::now();
    let c = crate::hash::Sha512::digest(&data);
    let ossl_mbs = 256.0 * 1.048576 / t.elapsed().as_secs_f64();
    assert_eq!(&a[..], b.as_ref());
    assert_eq!(&a[..], &c[..]);
    eprintln!("sha2: {sha2_mbs:.0} MB/s, ring: {ring_mbs:.0} MB/s, openssl: {ossl_mbs:.0} MB/s");
}

/// A volume without an index (no `e2d`): the default of a bare `fileparty` run.
fn setup_noindex() -> T {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("root")).unwrap();
    let cfg = format!(
        "[/]\n  {r}/root\n  accs:\n    rwmd: *\n",
        r = d.path().display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    T {
        vfs: Vfs::new(&cfg),
        d,
        up: Up2k::new(),
    }
}

/// Session 006 regression: without an index, the client's confirming handshake after the last
/// chunk started a NEW upload under a renamed name (8 copies per browser upload).
#[test]
fn confirming_handshake_without_an_index_is_done_not_a_copy() {
    let t = setup_noindex();
    let folder = t.folder("up");
    let file = data(1, 7);
    let r = t.up.handshake(&folder, hs("a.bin", &file), &who()).unwrap();
    assert_eq!(post(&t, &folder, &r, &file, &[0]).unwrap(), Progress::Done);

    let again = t.up.handshake(&folder, hs("a.bin", &file), &who()).unwrap();
    assert_eq!(again.name, "a.bin");
    assert!(again.hash.is_empty(), "nothing left to send");
    let names: Vec<_> = std::fs::read_dir(t.path("up"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["a.bin"], "no renamed copy, no .PARTIAL");

    // the file changed on disk: the entry is not trusted, the handshake is a new upload
    std::fs::write(t.path("up/a.bin"), b"edited").unwrap();
    let after = t.up.handshake(&folder, hs("a.bin", &file), &who()).unwrap();
    assert_ne!(
        after.name, "a.bin",
        "the edited file is kept, the upload renamed"
    );
    assert_eq!(after.hash.len(), 1);

    // the same content to another name while that upload is open: told to resume it
    let other = t.up.handshake(&folder, hs("b.bin", &file), &who());
    assert!(other.is_err());
}

#[test]
fn confirming_an_empty_file_without_an_index() {
    let t = setup_noindex();
    let folder = t.folder("");
    let r = t.up.handshake(&folder, hs("e.txt", b""), &who()).unwrap();
    assert!(r.hash.is_empty());
    let again = t.up.handshake(&folder, hs("e.txt", b""), &who()).unwrap();
    assert_eq!(again.name, "e.txt");
    assert_eq!(std::fs::read_dir(t.path("")).unwrap().count(), 1);
}

#[test]
fn join_never_doubles_a_slash() {
    assert_eq!(join("files", ""), "files");
    assert_eq!(join(&join("files", ""), "a"), "files/a");
    assert_eq!(join("", "a"), "a");
}

/// `lifetime`: uploads go when their time is up (an uploader's shorter `life` counts, through a
/// handshake too), files the scanner found never do, and a row whose file is already gone is
/// forgotten instead of blocking the sweep.
#[test]
fn lifetime_deletes_expired_uploads_only() {
    let t = setup_flags("lifetime: 3600");
    // an upload within the volume's lifetime, one about to be backdated past it
    t.put("l", "fresh.txt", b"fresh");
    t.put("l", "old.txt", b"old");
    // asked for 1 second, by handshake
    let folder = t.folder("l");
    let short = data(1, 41);
    let quick = Uploader {
        life: Some(1),
        ..who()
    };
    let r =
        t.up.handshake(&folder, hs("short.bin", &short), &quick)
            .unwrap();
    assert_eq!(post(&t, &folder, &r, &short, &[0]).unwrap(), Progress::Done);
    // not an upload: no up_at, kept whatever its age
    std::fs::write(t.path("l/found.txt"), "on disk").unwrap();
    fp_db::uploads::record_file(
        &mut db(&t),
        &fp_db::uploads::FileRow {
            dir: "l",
            name: "found.txt",
            size: 7,
            mtime: 0,
            ino: 0,
            hash: None,
            up_at: 0,
            up_ip: "",
            up_by: None,
            up_life: None,
        },
    )
    .unwrap();
    db(&t)
        .execute("UPDATE files SET up_at = NULL WHERE name = 'found.txt'", [])
        .unwrap();
    // a row whose file someone removed behind the server's back
    t.put("l", "ghost.txt", b"ghost");
    std::fs::remove_file(t.path("l/ghost.txt")).unwrap();
    db(&t)
        .execute(
            "UPDATE files SET up_at = up_at - 7200 WHERE name IN ('old.txt', 'ghost.txt')",
            [],
        )
        .unwrap();

    std::thread::sleep(Duration::from_millis(2100));
    let (gone, next) = t.up.graduate(&t.vfs);
    assert_eq!(gone, 3, "old.txt, short.bin and the ghost row");
    let mut left: Vec<String> = std::fs::read_dir(t.path("l"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["found.txt", "fresh.txt"]);
    // the next due is fresh.txt's, about an hour away
    let due = next.expect("fresh.txt is still counting down") - now();
    assert!((3500..=3600).contains(&due), "{due}");
    assert!(
        fp_db::uploads::get_file(&db(&t), "l", "ghost.txt")
            .unwrap()
            .is_none()
    );
    // a second sweep finds nothing
    assert_eq!(t.up.graduate(&t.vfs).0, 0);
}

/// A volume without a lifetime deletes nothing, however old the uploads.
#[test]
fn no_lifetime_no_deletes() {
    let t = setup();
    t.put("l", "old.txt", b"old");
    db(&t)
        .execute("UPDATE files SET up_at = up_at - 9999999", [])
        .unwrap();
    assert_eq!(t.up.graduate(&t.vfs), (0, None));
    assert!(t.path("l/old.txt").is_file());
}
