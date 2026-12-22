//! Shares: resolution in share space, the jail, and every way a share stops working.

use std::collections::BTreeSet;
use std::io::Read;
use std::os::unix::fs::symlink;

use super::*;

struct F {
    d: tempfile::TempDir,
    vfs: Vfs,
}

/// `/` = root (alice `rwmd.`), `/docs/inner` = another volume mounted inside the shared folder,
/// `/loose` = a follow-symlinks volume. Shares live under `/share`.
fn fixture() -> F {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for sub in [
        "root/docs/sub",
        "root/docs/inner",
        "other",
        "loose/in",
        "outside",
    ] {
        std::fs::create_dir_all(p.join(sub)).unwrap();
    }
    std::fs::write(p.join("root/top.txt"), "top").unwrap();
    std::fs::write(p.join("root/docs/a.txt"), "a").unwrap();
    std::fs::write(p.join("root/docs/b.txt"), "b").unwrap();
    std::fs::write(p.join("root/docs/.dot"), "d").unwrap();
    std::fs::write(p.join("root/docs/sub/c.txt"), "c").unwrap();
    std::fs::write(p.join("root/docs/inner/plain"), "under the mount").unwrap();
    std::fs::write(p.join("other/o.txt"), "o").unwrap();
    std::fs::write(p.join("outside/secret"), "s").unwrap();
    // inside the volume but outside the shared folder: still out of the share's reach
    symlink("../top.txt", p.join("root/docs/up-rel")).unwrap();
    symlink(p.join("root/top.txt"), p.join("root/docs/up-abs")).unwrap();
    symlink("../../outside/secret", p.join("root/docs/out-rel")).unwrap();
    symlink("../outside/secret", p.join("loose/in/out")).unwrap();
    symlink("../../outside", p.join("root/docs/out-dir")).unwrap();
    let cfg = format!(
        "[global]\n  shr: /share\n\
         [accounts]\n  alice: a\n  bob: b\n\
         [/]\n  {r}/root\n  accs:\n    rwmd.: alice\n    r: bob\n\
         [/docs/inner]\n  {r}/other\n  accs:\n    rwmd: alice\n\
         [/loose]\n  {r}/loose\n  accs:\n    rwmd: alice\n  flags:\n    follow-symlinks\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    F {
        vfs: Vfs::new(&cfg),
        d,
    }
}

fn vp(s: &str) -> VPath {
    VPath::parse(s).unwrap()
}

fn user(u: &str) -> UserName {
    UserName::new(u).unwrap()
}

fn share(key: &str, src: &str, perms: &str) -> Share {
    Share {
        key: ShareKey::new(key).unwrap(),
        src: vp(src),
        files: None,
        perms: Perms::parse(perms).unwrap(),
        pw: None,
        owner: user("alice"),
        owner_groups: BTreeSet::new(),
        created: 0,
        expires: None,
    }
}

fn anon() -> Identity {
    Identity::ANONYMOUS
}

fn read(r: &Resolved) -> std::io::Result<String> {
    let mut s = String::new();
    r.open(OpenMode::Read)?.read_to_string(&mut s)?;
    Ok(s)
}

fn names(r: &Resolved) -> Vec<String> {
    let mut v: Vec<_> = r
        .list()
        .unwrap()
        .entries
        .into_iter()
        .map(|e| e.name)
        .collect();
    v.sort();
    v
}

#[test]
fn public_folder_share_in_share_space() {
    let f = fixture();
    assert!(f.vfs.shares().insert(share("pub", "docs", "r")));
    let r = f
        .vfs
        .resolve(&vp("share/pub/sub/c.txt"), &anon(), Perms::READ)
        .unwrap();
    assert_eq!(read(&r).unwrap(), "c");
    // index-facing location is the source volume's; the client-facing one is share space
    assert_eq!(r.rem.as_str(), "docs/sub/c.txt");
    assert_eq!(r.vpath(), "share/pub/sub/c.txt");
    assert_eq!(r.vpath_of("docs/a.txt").as_deref(), Some("share/pub/a.txt"));
    assert_eq!(r.vpath_of("top.txt"), None);

    let root = f
        .vfs
        .resolve(&vp("share/pub"), &anon(), Perms::READ)
        .unwrap();
    assert!(root.is_top() && root.split_last().is_none());
    // no other volume's mount point, no symlink out of the jail (dotfiles: the caller filters
    // listings by `.`, as for volumes)
    assert_eq!(names(&root), [".dot", "a.txt", "b.txt", "sub"]);
    for p in ["share/pub/.dot", "share/pub/inner", "share/pub/inner/plain"] {
        assert_eq!(
            f.vfs.resolve(&vp(p), &anon(), Perms::READ).unwrap_err(),
            VfsError::NotFound,
            "{p}"
        );
    }
    // read-only: no writing
    assert!(matches!(
        f.vfs.resolve(&vp("share/pub/x"), &anon(), Perms::WRITE),
        Err(VfsError::Forbidden { .. })
    ));
    // the prefix itself and unknown keys
    for p in ["share", "share/nope", "share/nope/a.txt", "share/p%b"] {
        if let Ok(v) = VPath::parse(p) {
            assert!(f.vfs.resolve(&v, &anon(), Perms::empty()).is_err(), "{p}");
        }
    }
}

#[test]
fn the_jail_holds() {
    let f = fixture();
    f.vfs.shares().insert(share("j", "docs", "rwmd"));
    f.vfs.shares().insert(share("l", "loose/in", "rwmd"));
    // symlinks out of the shared folder fail, even into the same volume (and even with
    // follow-symlinks on the volume)
    for p in [
        "share/j/up-rel",
        "share/j/up-abs",
        "share/j/out-rel",
        "share/j/out-dir/secret",
        "share/l/out",
    ] {
        let r = f.vfs.resolve(&vp(p), &anon(), Perms::READ).unwrap();
        assert!(read(&r).is_err(), "{p} escaped");
    }
    // `..` never gets this far: VPath refuses it
    assert!(
        VPath::parse("share/j/../top.txt").is_err() || {
            let v = VPath::parse("share/j/../top.txt").unwrap();
            f.vfs.resolve(&v, &anon(), Perms::READ).is_err()
        }
    );
    // writes land inside the jail
    let r = f
        .vfs
        .resolve(&vp("share/j/sub/new"), &anon(), Perms::WRITE)
        .unwrap();
    r.split_last().unwrap().0.create_dir_all().unwrap();
    std::fs::write(r.ambient_path(), "n").unwrap();
    assert!(f.d.path().join("root/docs/sub/new").is_file());
}

#[test]
fn password_expiry_and_owner_checks() {
    let f = fixture();
    let mut s = share("pw", "docs", "r");
    s.pw = Some("$argon2id$whatever".into());
    f.vfs.shares().insert(s);
    let p = vp("share/pw/a.txt");
    assert_eq!(
        f.vfs.resolve(&p, &anon(), Perms::READ).unwrap_err(),
        VfsError::ShareLocked,
        "a locked share asks for its password"
    );
    let unlocked = Identity {
        share: Some(ShareKey::new("pw").unwrap()),
        ..Identity::ANONYMOUS
    };
    assert!(f.vfs.resolve(&p, &unlocked, Perms::READ).is_ok());
    // unlocking one share does not unlock another with a password
    let mut other = share("pw2", "docs", "r");
    other.pw = Some("$argon2id$whatever".into());
    f.vfs.shares().insert(other);
    assert!(
        f.vfs
            .resolve(&vp("share/pw2/a.txt"), &unlocked, Perms::READ)
            .is_err()
    );

    let mut s = share("old", "docs", "r");
    s.expires = Some(1);
    f.vfs.shares().insert(s);
    assert_eq!(
        f.vfs
            .resolve(&vp("share/old/a.txt"), &anon(), Perms::READ)
            .unwrap_err(),
        VfsError::ShareGone,
        "expired: the same answer as a key that never existed"
    );
    assert_eq!(
        f.vfs
            .resolve(&vp("share/nosuchkey/a.txt"), &anon(), Perms::READ)
            .unwrap_err(),
        VfsError::ShareGone
    );

    // the owner must still hold everything the share grants: bob has only `r`
    let mut s = share("bobs", "docs", "rw");
    s.owner = user("bob");
    f.vfs.shares().insert(s);
    assert!(
        f.vfs
            .resolve(&vp("share/bobs/a.txt"), &anon(), Perms::READ)
            .is_err()
    );
    let mut s = share("bobr", "docs", "r");
    s.owner = user("bob");
    f.vfs.shares().insert(s);
    assert!(
        f.vfs
            .resolve(&vp("share/bobr/a.txt"), &anon(), Perms::READ)
            .is_ok()
    );
    // a share whose source is a share is never valid
    f.vfs.shares().insert(share("loop", "share/loop", "r"));
    assert!(
        f.vfs
            .resolve(&vp("share/loop"), &anon(), Perms::READ)
            .is_err()
    );
}

#[test]
fn file_share_shows_only_its_files() {
    let f = fixture();
    let mut s = share("fs", "docs", "r");
    s.files = Some(["a.txt".to_owned()].into());
    f.vfs.shares().insert(s);
    let root = f
        .vfs
        .resolve(&vp("share/fs"), &anon(), Perms::READ)
        .unwrap();
    assert_eq!(names(&root), ["a.txt"]);
    assert!(
        f.vfs
            .resolve(&vp("share/fs/a.txt"), &anon(), Perms::READ)
            .is_ok()
    );
    for p in ["share/fs/b.txt", "share/fs/sub", "share/fs/sub/c.txt"] {
        assert!(f.vfs.resolve(&vp(p), &anon(), Perms::READ).is_err(), "{p}");
    }
    assert_eq!(root.vpath_of("docs/b.txt"), None);
}

#[test]
fn share_keys() {
    assert!(ShareKey::new("Ab_9-x").is_some());
    for bad in ["", "a/b", "a b", "é", &"x".repeat(65)] {
        assert!(ShareKey::new(bad).is_none(), "{bad}");
    }
    let k = ShareKey::random();
    assert_eq!(k.as_str().len(), 16);
    assert!(ShareKey::new(k.as_str()).is_some());
}

/// A stored identity (here a share's owner) is rebuilt against the config at every use: an
/// account that is gone, or a config group it was taken out of, grants nothing any more — even
/// where a rule grants every signed-in user (`@acct`). IdP-header groups are kept, and with an
/// IdP configured any name counts as an account (it cannot be checked).
#[test]
fn stored_identities_follow_the_config() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("root/docs")).unwrap();
    std::fs::write(d.path().join("root/docs/a.txt"), "a").unwrap();
    let vfs = |accounts: &str, groups: &str, idp: &str| {
        // `editors` must be defined: by default only bob is in it
        let groups = if groups.is_empty() {
            "  editors: bob\n"
        } else {
            groups
        };
        let cfg = format!(
            "[global]\n  shr: /share\n{idp}[accounts]\n{accounts}[groups]\n{groups}\
             [/]\n  {r}/root\n  accs:\n    rw: @acct\n    rwmd: @editors\n",
            r = d.path().display()
        );
        Vfs::new(&fp_config::Config::from_str("t.conf", &cfg).unwrap())
    };
    let get = |v: &Vfs, s: Share| {
        v.shares().insert(s);
        v.resolve(&vp("share/k/a.txt"), &anon(), Perms::READ)
            .map(|_| ())
    };
    let mut s = share("k", "docs", "r");
    assert_eq!(
        get(&vfs("  alice: a\n  bob: b\n", "", ""), s.clone()),
        Ok(())
    );
    // alice deleted from [accounts]: her share is orphaned although `@acct` still grants `r`
    assert_eq!(
        get(&vfs("  bob: b\n", "", ""), s.clone()),
        Err(VfsError::ShareGone)
    );
    // ... unless an IdP is configured: then any name may be an account
    let idp = "  idp-h-usr: Remote-User\n";
    assert_eq!(get(&vfs("  bob: b\n", "", idp), s.clone()), Ok(()));

    // a `d` share needs `editors`; the stored group list says so, the config no longer does
    s.perms = Perms::parse("rd").unwrap();
    s.owner_groups = [GroupName::new("editors").unwrap()].into();
    let acc = "  alice: a\n  bob: b\n";
    assert_eq!(get(&vfs(acc, "  editors: alice\n", ""), s.clone()), Ok(()));
    assert_eq!(
        get(&vfs(acc, "  editors: bob\n", ""), s.clone()),
        Err(VfsError::ShareGone)
    );
    // a group the config does not define came from the IdP header: kept
    let idp_rules = "  idp-h-usr: Remote-User\n  idp-h-grp: Remote-Groups\n";
    let cfg_idp = format!(
        "[global]\n  shr: /share\n{idp_rules}[/]\n  {r}/root\n  accs:\n    rwmd: @idpeds\n",
        r = d.path().display()
    );
    let v = Vfs::new(&fp_config::Config::from_str("t.conf", &cfg_idp).unwrap());
    s.owner_groups = [GroupName::new("idpeds").unwrap()].into();
    assert_eq!(get(&v, s), Ok(()));
}

/// New keys a client picks must be long and not plain (`shr-kmin`, docs/SECURITY.md); keys read
/// back (upstream's imported `shares.db`, a URL) only need the charset, so old short keys work.
#[test]
fn share_keys_chosen_must_be_strong_but_stored_ones_stay_valid() {
    use crate::share::WeakKey;
    for weak in ["abc", "photos", "x1"] {
        assert_eq!(
            ShareKey::chosen(weak, 12),
            Err(WeakKey::TooShort { min: 12 }),
            "{weak}"
        );
        assert!(ShareKey::new(weak).is_some(), "stored {weak} still reads");
    }
    for plain in [
        "aaaaaaaaaaaa",
        "abababababab",
        "202611281200",
        "abcabcabcabc",
    ] {
        assert_eq!(
            ShareKey::chosen(plain, 12),
            Err(WeakKey::TooPlain { distinct: 6 }),
            "{plain}"
        );
    }
    for bad in [".cpr", "a/b", "dot.dotdotdot", ""] {
        assert_eq!(ShareKey::chosen(bad, 1), Err(WeakKey::Charset), "{bad}");
        assert!(ShareKey::new(bad).is_none(), "{bad} is never a key");
    }
    assert!(ShareKey::chosen("holiday-pics-2026", 12).is_ok());
    assert!(
        ShareKey::chosen("short1", 6).is_ok(),
        "shr-kmin lowers the bar"
    );
    let r = ShareKey::random();
    assert_eq!(
        ShareKey::chosen(r.as_str(), 16).map(|k| k.as_str().len()),
        Ok(16)
    );
}
