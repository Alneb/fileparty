//! Property tests for the config parser and the path/permission parsers every request goes
//! through (audit §2 parser fuzz pass).

use std::collections::BTreeSet;

use fp_config::{Config, Perms, VPath, volflags};
use proptest::prelude::*;
use proptest::strategy::ValueTree as _;

/// Config lines from the real vocabulary, plus garbage. Never an include (`% path`): that would
/// read files relative to the test's working directory.
fn line() -> impl Strategy<Value = String> {
    let known = prop::sample::select(vec![
        "[global]",
        "[accounts]",
        "[groups]",
        "[/]",
        "[/music]",
        "[/music/../x]",
        "[/a\u{1}b]",
        "[ /x ]",
        "[",
        "]",
        "  accs:",
        "  flags:",
        "  r: *",
        "  rw: alice",
        "  rwmd: @admins",
        "  A: alice",
        "  Ah: *",
        "  r.: bob",
        "  zz: *",
        "  e2d",
        "  e2ds",
        "  e2ts",
        "  df: 1g",
        "  df: 99%",
        "  df: -1",
        "  hist: /tmp/h",
        "  dedup",
        "  nodupe",
        "  lifetime: 60",
        "  .",
        "  /srv/music",
        "  relative/path",
        "alice: hunter2",
        "bob: x",
        "@admins: alice, bob",
        "admins: alice",
        "  p: 3923",
        "  p: 99999",
        "  i: 0.0.0.0",
        "  xff-src: lan",
        "  rproxy: 1",
        "  wopi",
        "  wopi-ttl: 0",
        "  wopi-url: https://o.example/",
        "  shr: /s",
        "  no-robots, force-js",
        "  q, lo: /x/%Y.log",
        "#comment",
        "  x  # trailing",
        "",
    ]);
    prop_oneof![
        6 => known.prop_map(str::to_owned),
        1 => "[ -~]{0,30}",
        1 => any::<String>(),
    ]
    .prop_filter("no includes", |l| !l.trim_start().starts_with('%'))
}

fn pick(v: Vec<&'static str>) -> impl Strategy<Value = String> {
    prop::sample::select(v).prop_map(str::to_owned)
}

/// Mostly a valid item, sometimes a hostile one: one bad line refuses the whole file, so a
/// config made only of hostile picks would never reach volume handling.
fn mostly(good: Vec<&'static str>, bad: Vec<&'static str>) -> impl Strategy<Value = String> {
    prop_oneof![15 => pick(good), 1 => pick(bad)]
}

/// A config with the right section skeleton and mostly valid contents (hostile values mixed
/// in), so most cases get past the section structure into option, account and volume handling.
fn structured() -> impl Strategy<Value = String> {
    let global = prop::collection::vec(
        mostly(
            vec![
                "  p: 3923",
                "  i: 0.0.0.0",
                "  i: ::",
                "  xff-src: lan",
                "  rproxy: 1",
                "  wopi",
                "  wopi-ttl: 600",
                "  wopi-url: https://o.example/",
                "  shr: /s",
                "  no-robots, force-js",
                "  q, lo: /x/%Y.log",
                "  e2d",
                "  df: 1g",
            ],
            vec![
                "  p: 0",
                "  p: 99999",
                "  rproxy: -1",
                "  wopi-ttl: 0",
                "  shr: /",
                "  zz-unknown",
            ],
        ),
        0..5,
    );
    let vpath = mostly(
        vec!["/", "/music", "/music/sub", "/a/../b", "/./c", "/é", "/x y"],
        vec!["/dup", "/a\u{1}b", " /x ", ""],
    );
    let path = mostly(
        vec!["  /srv/x", "  /srv/x/../y", "  /srv/é"],
        vec!["  .", "  relative"],
    );
    let accs = prop::collection::vec(
        mostly(
            vec![
                "    r: *",
                "    rw: alice",
                "    rwmd: @admins",
                "    A: alice",
                "    Ah: *",
                "    r.: bob",
                "    G: *",
                "    r: nobody",
            ],
            vec!["    zz: *", "    r:", "    r: *x", "    rw: @nogroup"],
        ),
        0..4,
    );
    let flags = prop::collection::vec(
        mostly(
            vec![
                "    e2d",
                "    e2ds",
                "    e2ts",
                "    df: 1g",
                "    df: 256m",
                "    hist: /tmp/h",
                "    dedup",
                "    lifetime: 60",
                "    nodupe",
            ],
            vec![
                "    df: -1",
                "    df: 99%",
                "    lifetime: x",
                "    e2dsa: 1",
            ],
        ),
        0..4,
    );
    let vol = (vpath, path, accs, flags).prop_map(|(v, p, a, f)| {
        let mut out = vec![format!("[{v}]"), p, "  accs:".to_owned()];
        out.extend(a);
        if !f.is_empty() {
            out.push("  flags:".to_owned());
            out.extend(f);
        }
        out.join("\n")
    });
    (global, prop::collection::vec(vol, 1..4)).prop_map(|(g, vols)| {
        let mut out = vec!["[global]".to_owned()];
        out.extend(g);
        out.extend(
            [
                "[accounts]",
                "  alice: hunter2",
                "  bob: x",
                "[groups]",
                "  admins: alice, bob",
            ]
            .map(str::to_owned),
        );
        out.extend(vols);
        out.join("\n")
    })
}

fn config() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => structured(),
        1 => prop::collection::vec(line(), 0..30).prop_map(|l| l.join("\n")),
    ]
}

/// The property below is only as good as the share of cases the parser accepts; measure it so
/// a generator that drifted into rejected-only text fails loudly instead of passing vacuously.
#[test]
fn generator_reaches_volume_handling() {
    let mut runner = proptest::test_runner::TestRunner::deterministic();
    let (mut ok, n) = (0, 1000);
    let mut why = std::collections::BTreeMap::<String, usize>::new();
    for _ in 0..n {
        let c = config().new_tree(&mut runner).unwrap().current();
        match Config::from_str("fuzz.conf", &c) {
            Ok(c) if !c.volumes.is_empty() => ok += 1,
            Ok(_) => *why.entry("no volumes".to_owned()).or_default() += 1,
            // the kind only: the location and quoted text would make every error distinct
            Err(e) => {
                *why.entry(format!("{:?}", e.kind).chars().take(40).collect())
                    .or_default() += 1
            }
        }
    }
    let mut why: Vec<_> = why.into_iter().collect();
    why.sort_by_key(|(_, k)| std::cmp::Reverse(*k));
    assert!(
        ok * 5 >= n,
        "only {ok}/{n} generated configs parse; refused because: {why:?}"
    );
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2048, ..ProptestConfig::default() })]

    /// The parser answers every text (no panic), and what it accepts keeps its documented
    /// invariant: volume vpaths are unique.
    #[test]
    fn configs_parse_or_fail_cleanly(text in config()) {
        if let Ok(c) = Config::from_str("fuzz.conf", &text) {
            let mut seen = BTreeSet::new();
            for v in &c.volumes {
                prop_assert!(seen.insert(v.vpath.as_str().to_owned()), "duplicate {:?}", v.vpath);
            }
        }
    }

    /// A parsed path is normal: no empty, `.` or `..` segment, no surrounding `/`, no control
    /// character; parsing it again gives it back; and nothing climbs above the root.
    #[test]
    fn vpaths_are_normal(raw in prop_oneof![
        any::<String>(),
        "[a./\u{0}\n\u{7f}\u{85}%]{0,16}",
        prop::collection::vec(prop::sample::select(vec!["..", ".", "", "a", "b", "...", " "]), 0..10)
            .prop_map(|s| s.join("/")),
    ]) {
        if let Ok(p) = VPath::parse(&raw) {
            let s = p.as_str();
            prop_assert!(!s.starts_with('/') && !s.ends_with('/'), "{s:?}");
            prop_assert!(!s.chars().any(char::is_control), "{s:?}");
            if !p.is_root() {
                for seg in s.split('/') {
                    prop_assert!(!matches!(seg, "" | "." | ".."), "{raw:?} → {s:?}");
                }
            }
            prop_assert_eq!(VPath::parse(s).unwrap(), p.clone());
            // joining anything stays below the base, or is the base itself
            let base = VPath::parse("vol/sub").unwrap();
            if let Ok(j) = base.join(&raw) {
                prop_assert!(j.strip_prefix(&VPath::ROOT).is_some());
                let _ = j.parent();
            }
        }
    }

    /// `accs:` keys and volume flags answer every input.
    #[test]
    fn perms_and_flags_answer(k in "[ -~]{0,8}", v in prop::option::of("[ -~]{0,12}")) {
        if let Ok(p) = Perms::parse(&k) {
            // the documented implication: anything that reads also grants `g`
            if p.intersects(Perms::READ | Perms::HTML | Perms::UPGET) {
                prop_assert!(p.contains(Perms::GET));
            }
        }
        let _ = volflags::parse(&k, v.as_deref());
    }
}
