//! The share database and the importer from upstream's `shares.db`.

use super::shares::*;
use fp_vfs::{Perms, ShareKey};

/// An upstream `shares.db` (schema 2, as `svchub.py` creates it) with a few shapes of share.
fn upstream_db(path: &std::path::Path, pw: &str) {
    let c = rusqlite::Connection::open(path).unwrap();
    c.execute_batch(
        "create table kv (k text, v int);
         create table sh (k text, pw text, vp text, pr text, st int, un text, t0 int, t1 int);
         create table sf (k text, vp text);
         insert into kv values ('sver', 2);",
    )
    .unwrap();
    let ins = |k: &str, pw: &str, vp: &str, pr: &str, st: i64, t1: i64| {
        c.execute(
            "insert into sh values (?1, ?2, ?3, ?4, ?5, 'alice', 1700000000, ?6)",
            rusqlite::params![k, pw, vp, pr, st, t1],
        )
        .unwrap();
    };
    ins("folder", "", "docs/photos", "rwmd", 0, 0);
    ins("locked", pw, "docs", "r", 0, 1900000000);
    ins("files", "", "docs", "rg", 2, 0);
    ins("bad key!", "", "docs", "r", 0, 0);
    ins("nothing", "", "docs", "", 0, 0);
    ins("lostfiles", "", "docs", "r", 1, 0);
    c.execute_batch(
        "insert into sf values ('files', 'a.txt'); insert into sf values ('files', 'b.txt');",
    )
    .unwrap();
}

#[test]
fn import_carries_shares_over_once() {
    let d = tempfile::tempdir().unwrap();
    let up = d.path().join("shares.db");
    upstream_db(&up, "plainpw");
    let db = ShareDb::open(&d.path().join("hist").join(SHARES_DB_NAME)).unwrap();
    let hash = |pw: &str| Ok(format!("H({pw})"));
    let rep = import_upstream(&up, &db, UpstreamPw::Plain(&hash)).unwrap();
    assert_eq!(rep.imported, ["folder", "locked", "files"]);
    let skipped: Vec<_> = rep.skipped.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(skipped, ["bad key!", "nothing", "lostfiles"]);

    // a second run changes nothing
    let rep = import_upstream(&up, &db, UpstreamPw::Plain(&hash)).unwrap();
    assert!(rep.imported.is_empty());
    assert_eq!(rep.existing.len(), 3);

    let mut all = db.load().unwrap();
    all.sort_by(|a, b| a.key.cmp(&b.key));
    let by = |k: &str| all.iter().find(|s| s.key.as_str() == k).unwrap();
    let f = by("folder");
    assert_eq!(f.src.as_str(), "docs/photos");
    assert_eq!(f.perms, Perms::parse("rwmd").unwrap());
    assert_eq!(
        (f.pw.as_deref(), f.expires, f.files.is_none()),
        (None, None, true)
    );
    assert_eq!(f.created, 1_700_000_000);
    let l = by("locked");
    assert_eq!(
        (l.pw.as_deref(), l.expires),
        (Some("H(plainpw)"), Some(1_900_000_000))
    );
    let fs = by("files");
    assert_eq!(
        fs.files.as_ref().unwrap().iter().collect::<Vec<_>>(),
        ["a.txt", "b.txt"]
    );
}

#[test]
fn hashed_upstream_passwords_are_kept_verbatim() {
    let d = tempfile::tempdir().unwrap();
    let up = d.path().join("shares.db");
    upstream_db(&up, "+c2FsdHlzYWx0eWhhc2hoYXNoaGFzaA");
    let db = ShareDb::open(&d.path().join(SHARES_DB_NAME)).unwrap();
    import_upstream(&up, &db, UpstreamPw::Hashed).unwrap();
    let all = db.load().unwrap();
    let l = all.iter().find(|s| s.key.as_str() == "locked").unwrap();
    assert_eq!(l.pw.as_deref(), Some("+c2FsdHlzYWx0eWhhc2hoYXNoaGFzaA"));
}

#[test]
fn insert_delete_expire_prune() {
    let d = tempfile::tempdir().unwrap();
    let db = ShareDb::open(&d.path().join(SHARES_DB_NAME)).unwrap();
    let mk = |k: &str, exp: Option<i64>| fp_vfs::Share {
        key: ShareKey::new(k).unwrap(),
        src: fp_vfs::VPath::parse("docs").unwrap(),
        files: Some(["x".to_owned()].into()),
        perms: Perms::READ | Perms::GET,
        pw: None,
        owner: fp_vfs::UserName::new("alice").unwrap(),
        owner_groups: [fp_vfs::GroupName::new("staff").unwrap()].into(),
        created: 1,
        expires: exp,
    };
    assert!(db.insert(&mk("a", Some(100))).unwrap());
    assert!(!db.insert(&mk("a", None)).unwrap(), "keys are unique");
    assert!(db.insert(&mk("b", None)).unwrap());
    assert!(db.insert(&mk("c", Some(500))).unwrap());
    assert_eq!(db.load().unwrap().len(), 3);
    let loaded = db.load().unwrap();
    assert_eq!(
        loaded.iter().find(|s| s.key.as_str() == "a").unwrap(),
        &mk("a", Some(100))
    );

    assert!(
        db.set_expires(&ShareKey::new("c").unwrap(), Some(50))
            .unwrap(),
        "updating an existing share reports a row changed"
    );
    assert!(
        !db.set_expires(&ShareKey::new("nope").unwrap(), Some(50))
            .unwrap(),
        "updating a missing share reports no row changed"
    );
    let gone = db.prune(200).unwrap();
    let mut gone: Vec<_> = gone.iter().map(|k| k.as_str().to_owned()).collect();
    gone.sort();
    assert_eq!(gone, ["a", "c"]);
    assert!(db.delete(&ShareKey::new("b").unwrap()).unwrap());
    assert!(db.load().unwrap().is_empty());
    // the file rows went with their shares
    let c = rusqlite::Connection::open(d.path().join(SHARES_DB_NAME)).unwrap();
    let n: i64 = c
        .query_row("SELECT count(*) FROM share_files", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}
