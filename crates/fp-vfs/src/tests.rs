use std::collections::BTreeSet;
use std::os::unix::fs::symlink;

use super::*;

struct Fixture {
    _dir: tempfile::TempDir,
    vfs: Vfs,
    outside: PathBuf,
}

/// A small tree shaped like a real deployment:
/// `/` (pub, `rwmdh @user`, `A @admin`), `/priv` (admin only), `/.deploy` (`w @admin`),
/// `/ui` (`h *`), `/loose` (follow-symlinks), plus a secret file outside every volume.
fn fixture() -> Fixture {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for sub in ["root/sub", "priv", "deploy", "ui", "loose", "outside"] {
        std::fs::create_dir_all(p.join(sub)).unwrap();
    }
    std::fs::write(p.join("root/a.txt"), "a").unwrap();
    std::fs::write(p.join("root/.hidden"), "h").unwrap();
    std::fs::write(p.join("root/sub/b.txt"), "b").unwrap();
    std::fs::write(p.join("outside/secret"), "s").unwrap();
    symlink("sub/b.txt", p.join("root/inside-link")).unwrap();
    symlink("../outside/secret", p.join("root/escape-rel")).unwrap();
    symlink(p.join("outside/secret"), p.join("root/escape-abs")).unwrap();
    symlink("../outside", p.join("root/escape-dir")).unwrap();
    symlink("../outside/secret", p.join("loose/escape-rel")).unwrap();

    let cfg = format!(
        "[global]\n  idp-h-grp: remote-groups\n[groups]\n  admin: root\n\
         [/]\n  {r}/root\n  accs:\n    rwmdh: @user\n    A: @admin\n\
         [/priv]\n  {r}/priv\n  accs:\n    A: @admin\n\
         [/.deploy]\n  {r}/deploy\n  accs:\n    w: @admin\n\
         [/ui]\n  {r}/ui\n  accs:\n    h: *\n\
         [/loose]\n  {r}/loose\n  accs:\n    r: *\n  flags:\n    follow-symlinks\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("test.conf", &cfg).unwrap();
    Fixture {
        vfs: Vfs::new(&cfg),
        outside: p.join("outside"),
        _dir: d,
    }
}

fn vp(s: &str) -> VPath {
    VPath::parse(s).unwrap()
}

fn who(user: &str, groups: &[&str]) -> Identity {
    Identity {
        user: Some(UserName::new(user).unwrap()),
        groups: groups
            .iter()
            .map(|g| GroupName::new(g).unwrap())
            .collect::<BTreeSet<_>>(),
        share: None,
        scope: None,
    }
}

fn read(f: &Fixture, path: &str, id: &Identity) -> io::Result<String> {
    let r = f
        .vfs
        .resolve(&vp(path), id, Perms::READ)
        .map_err(|e| io::Error::other(e.to_string()))?;
    std::io::read_to_string(r.open(OpenMode::Read)?)
}

#[test]
fn longest_prefix_owns_the_path() {
    let f = fixture();
    let Node::Volume { vol, rem } = f.vfs.lookup(&vp("priv/x/y")) else {
        panic!()
    };
    assert_eq!((vol.vpath.as_str(), rem.as_str()), ("priv", "x/y"));
    let Node::Volume { vol, rem } = f.vfs.lookup(&vp("privy")) else {
        panic!()
    };
    assert_eq!((vol.vpath.as_str(), rem.as_str()), ("", "privy"));
}

#[test]
fn perms_are_evaluated_per_identity() {
    let f = fixture();
    let user = who("alice", &["user"]);
    let admin = who("root", &["admin"]);
    assert_eq!(read(&f, "a.txt", &user).unwrap(), "a");
    // Anonymous: nothing on `/`, so it does not even exist for them.
    assert_eq!(
        f.vfs
            .resolve(&vp("a.txt"), &Identity::ANONYMOUS, Perms::READ)
            .unwrap_err(),
        VfsError::NotFound
    );
    // A user probing a private volume gets NotFound, not Forbidden.
    assert_eq!(
        f.vfs.resolve(&vp("priv"), &user, Perms::READ).unwrap_err(),
        VfsError::NotFound
    );
    assert!(
        f.vfs
            .resolve(&vp("priv"), &admin, Perms::READ | Perms::ADMIN)
            .is_ok()
    );
    // /ui: `h` gives get, not read (no listing).
    let ui = f
        .vfs
        .resolve(&vp("ui"), &Identity::ANONYMOUS, Perms::GET)
        .unwrap();
    assert!(!ui.perms.contains(Perms::READ));
    assert_eq!(
        f.vfs
            .resolve(&vp("ui"), &Identity::ANONYMOUS, Perms::READ)
            .unwrap_err(),
        VfsError::Forbidden {
            needed: Perms::READ
        }
    );
}

#[test]
fn dotfiles_need_the_dot_permission() {
    let f = fixture();
    assert_eq!(
        f.vfs
            .resolve(&vp(".hidden"), &who("alice", &["user"]), Perms::READ)
            .unwrap_err(),
        VfsError::NotFound
    );
    assert_eq!(read(&f, ".hidden", &who("root", &["admin"])).unwrap(), "h");
    // The .deploy volume's own name does not count: admin may write there without `.`.
    assert!(
        f.vfs
            .resolve(
                &vp(".deploy/bundle.tar"),
                &who("root", &["admin"]),
                Perms::WRITE
            )
            .is_ok()
    );
}

#[test]
fn write_only_inbox_cannot_be_read() {
    let f = fixture();
    let admin = who("root", &["admin"]);
    assert_eq!(
        f.vfs
            .resolve(&vp(".deploy/x"), &admin, Perms::READ)
            .unwrap_err(),
        VfsError::Forbidden {
            needed: Perms::READ
        }
    );
    let r = f
        .vfs
        .resolve(&vp(".deploy/new.bin"), &admin, Perms::WRITE)
        .unwrap();
    std::io::Write::write_all(&mut r.open(OpenMode::CreateNew).unwrap(), b"x").unwrap();
    assert!(
        r.open(OpenMode::CreateNew).is_err(),
        "create_new must not clobber"
    );
}

#[test]
fn symlinks_inside_the_volume_work() {
    let f = fixture();
    assert_eq!(
        read(&f, "inside-link", &who("alice", &["user"])).unwrap(),
        "b"
    );
}

#[test]
fn symlinks_cannot_escape_by_default() {
    let f = fixture();
    let admin = who("root", &["admin"]);
    for p in ["escape-rel", "escape-abs", "escape-dir/secret"] {
        let r = read(&f, p, &admin);
        assert!(r.is_err(), "{p} escaped the volume: {r:?}");
    }
    let r = f
        .vfs
        .resolve(&vp("escape-dir"), &admin, Perms::READ)
        .unwrap();
    assert!(
        r.open_dir().is_err(),
        "a directory symlink out of the volume must not open"
    );
    assert!(
        f.outside.join("secret").exists(),
        "the target exists; only containment stopped it"
    );
}

#[test]
fn follow_symlinks_is_an_explicit_opt_out() {
    let f = fixture();
    assert_eq!(
        read(&f, "loose/escape-rel", &Identity::ANONYMOUS).unwrap(),
        "s"
    );
}

#[test]
fn mount_children_hide_private_and_dot_volumes() {
    let f = fixture();
    let names = |id: &Identity| {
        f.vfs
            .mount_children(&VPath::ROOT, id)
            .into_keys()
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&Identity::ANONYMOUS), ["loose", "ui"]);
    assert_eq!(names(&who("alice", &["user"])), ["loose", "ui"]);
    // admin has `w` on .deploy but not `.`: still hidden from listings (it is reachable by name).
    assert_eq!(names(&who("root", &["admin"])), ["loose", "priv", "ui"]);
}

#[test]
fn listing_hides_escaping_symlinks() {
    let f = fixture();
    let r = f
        .vfs
        .resolve(&VPath::ROOT, &who("root", &["admin"]), Perms::READ)
        .unwrap();
    let l = r.list().unwrap();
    let mut names: Vec<_> = l.entries.iter().map(|e| e.name.as_str()).collect();
    names.sort();
    assert_eq!(names, [".hidden", "a.txt", "inside-link", "sub"]);
    assert_eq!(l.skipped, 3, "escape-rel, escape-abs, escape-dir");
    assert!(l.entries.iter().any(|e| e.name == "sub" && e.is_dir));
}

#[test]
fn walk_crosses_readable_mounts_and_respects_perms() {
    let f = fixture();
    let rels = |id: &Identity, dots: bool| {
        Walker::new(&f.vfs, id, VPath::ROOT, dots)
            .map(|w| w.rel)
            .collect::<Vec<_>>()
    };
    let admin = who("root", &["admin"]);
    let all = rels(&admin, true);
    assert_eq!(
        all,
        [
            ".hidden",
            "a.txt",
            "inside-link",
            "sub",
            "loose",
            "priv",
            "sub/b.txt",
            "loose/escape-rel"
        ],
    );
    // alice: no dotfiles, no /priv; /ui is `h` only (not readable) so it is not descended or listed.
    assert_eq!(
        rels(&who("alice", &["user"]), true),
        [
            "a.txt",
            "inside-link",
            "sub",
            "loose",
            "sub/b.txt",
            "loose/escape-rel"
        ]
    );
}

/// Audit F7: server state the config puts *inside* a volume root — the global `hist` (password
/// and share-password hashes, WOPI sessions) and another volume's `hist` — is refused like the
/// volume's own `.hist`, even to an identity with every permission including `.`.
#[test]
fn server_state_inside_a_volume_is_never_served() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for sub in ["srv/state", "srv/b/.hist", "srv/other"] {
        std::fs::create_dir_all(p.join(sub)).unwrap();
    }
    std::fs::write(p.join("srv/state/fileparty-chpw.json"), "{}").unwrap();
    std::fs::write(p.join("srv/b/.hist/x"), "x").unwrap();
    std::fs::write(p.join("srv/other/f"), "f").unwrap();
    // `/` over srv with the global hist inside it; `/b` over srv/b with its own hist (the
    // volume flag) at srv/b/.hist, also visible through `/` as b/.hist
    let cfg = format!(
        "[global]\n  hist: {r}/srv/state\n\
         [/]\n  {r}/srv\n  accs:\n    rwmda.: *\n\
         [/bee]\n  {r}/srv/b\n  accs:\n    rwmda.: *\n  flags:\n    hist: {r}/srv/b/.hist\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let vfs = Vfs::new(&cfg);
    let any = Identity::ANONYMOUS;
    for path in [
        "state",
        "state/fileparty-chpw.json",
        "b/.hist",
        "b/.hist/x",
        "bee/.hist/x",
    ] {
        assert_eq!(
            vfs.resolve(&vp(path), &any, Perms::empty()).err(),
            Some(VfsError::NotFound),
            "{path}"
        );
    }
    assert!(vfs.resolve(&vp("other/f"), &any, Perms::READ).is_ok());
    let root = vfs.resolve(&vp(""), &any, Perms::READ).unwrap();
    let names: Vec<String> = root
        .list()
        .unwrap()
        .entries
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert!(!names.contains(&"state".to_owned()), "{names:?}");
    assert!(names.contains(&"other".to_owned()), "{names:?}");
    let b = vfs.resolve(&vp("b"), &any, Perms::READ).unwrap();
    let names: Vec<String> = b
        .list()
        .unwrap()
        .entries
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert!(!names.contains(&".hist".to_owned()), "{names:?}");
    // a recursive delete of a folder holding server state is refused
    assert!(vfs.has_volume_below(&root));
    let other = vfs.resolve(&vp("other"), &any, Perms::READ).unwrap();
    assert!(!vfs.has_volume_below(&other));
}

/// Link farms (Tube Archivist: `YouTube_symlinks/<ch>/x → /w/hdd2/YT/<ch>/x`) use
/// absolute symlinks. RESOLVE_BENEATH refuses those outright; one that lands inside the volume
/// is followed (listed, opened, its folder browsed), one that leaves it still is not.
#[test]
fn absolute_symlinks_inside_the_volume_work() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for sub in ["vol/YT/ch", "vol/links", "outside"] {
        std::fs::create_dir_all(p.join(sub)).unwrap();
    }
    std::fs::write(p.join("vol/YT/ch/v.txt"), "video").unwrap();
    std::fs::write(p.join("outside/secret"), "s").unwrap();
    symlink(p.join("vol/YT/ch/v.txt"), p.join("vol/links/abs-file")).unwrap();
    symlink(p.join("vol/YT/ch"), p.join("vol/links/abs-dir")).unwrap();
    // a non-normalised target that stays inside, and one that climbs out
    symlink(
        p.join("vol/YT/../YT/ch/v.txt"),
        p.join("vol/links/abs-dots"),
    )
    .unwrap();
    symlink(p.join("vol/../outside/secret"), p.join("vol/links/abs-out")).unwrap();
    symlink(p.join("outside/secret"), p.join("vol/links/abs-out2")).unwrap();
    let cfg = format!("[/]\n  {}/vol\n  accs:\n    r: *\n", p.display());
    let vfs = Vfs::new(&fp_config::Config::from_str("t.conf", &cfg).unwrap());
    let anon = Identity::ANONYMOUS;
    let get = |path: &str| {
        let r = vfs.resolve(&vp(path), &anon, Perms::READ).unwrap();
        r.open(OpenMode::Read).and_then(std::io::read_to_string)
    };
    assert_eq!(get("links/abs-file").unwrap(), "video");
    assert_eq!(get("links/abs-dots").unwrap(), "video");
    assert_eq!(get("links/abs-dir/v.txt").unwrap(), "video");
    for out in ["links/abs-out", "links/abs-out2"] {
        assert!(get(out).is_err(), "{out} escaped the volume");
    }
    let r = vfs.resolve(&vp("links"), &anon, Perms::READ).unwrap();
    let l = r.list().unwrap();
    let mut names: Vec<_> = l
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.is_dir, e.len))
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            ("abs-dir", true, names[0].2),
            ("abs-dots", false, 5),
            ("abs-file", false, 5)
        ]
    );
    assert_eq!(l.skipped, 2, "abs-out, abs-out2");
    // browsing into the linked folder
    let r = vfs
        .resolve(&vp("links/abs-dir"), &anon, Perms::READ)
        .unwrap();
    assert_eq!(r.list().unwrap().entries.len(), 1);
}

/// Upstream's `accs:` subtraction: a leading `-` removes those perms from the union.
#[test]
fn accs_subtraction_narrows_the_union() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("root")).unwrap();
    let cfg = format!(
        "[global]\n[/]\n  {}/root\n  accs:\n    r: *, -@acct\n",
        p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let vfs = Vfs::new(&cfg);
    // Everyone grants r; the subtraction takes it back from every signed-in account.
    assert!(
        vfs.resolve(&vp(""), &who("alice", &[]), Perms::READ)
            .is_err(),
        "a signed-in user is subtracted"
    );
    // Anonymous is not @acct (the all-users group), so Everyone's r stays.
    assert!(
        vfs.resolve(&vp(""), &Identity::ANONYMOUS, Perms::READ)
            .is_ok()
    );
}
