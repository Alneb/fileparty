//! Regression test: a real homelab deployment's config (upstream syntax, fake password) parses into
//! what that deployment expects, including the exact set of startup warnings.

use std::time::Duration;

use fp_config::global::{LegacyHashAlg, TrustedProxies};
use fp_config::{Config, Perms, Principal, Secret, UserName, VPath, WarningKind};

fn cfg() -> Config {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/homelab.conf");
    Config::load(std::path::Path::new(p)).unwrap_or_else(|e| panic!("{e}"))
}

fn vol<'a>(c: &'a Config, vp: &str) -> &'a fp_config::Volume {
    let vp = VPath::parse(vp).unwrap();
    c.volumes
        .iter()
        .find(|v| v.vpath == vp)
        .unwrap_or_else(|| panic!("no volume {vp}"))
}

fn group(g: &str) -> Principal {
    Principal::Group(fp_config::GroupName::new(g).unwrap())
}

#[test]
fn volumes_and_paths() {
    let c = cfg();
    let names: Vec<_> = c.volumes.iter().map(|v| v.vpath.to_string()).collect();
    assert_eq!(
        names,
        [
            "/",
            "/log",
            "/VM_share",
            "/.deploy",
            "/ui",
            "/hdd0",
            "/hdd1",
            "/hdd2",
            "/ssd"
        ]
    );
    assert_eq!(vol(&c, "ssd").path, std::path::Path::new("/w/ssd"));
    assert_eq!(vol(&c, "").path, std::path::Path::new("/cfg/root"));
}

#[test]
fn access_rules() {
    let c = cfg();
    let root = vol(&c, "");
    assert_eq!(root.rules.len(), 2);
    assert_eq!(root.rules[0].principal, group("user"));
    assert_eq!(root.rules[0].perms, Perms::parse("rwmdh").unwrap());
    assert_eq!(root.rules[1].principal, group("admin"));
    assert!(
        root.rules[1]
            .perms
            .contains(Perms::ADMIN | Perms::HTML | Perms::DOT)
    );

    let deploy = vol(&c, ".deploy");
    assert_eq!(
        deploy.rules[0].perms,
        Perms::WRITE,
        "the deploy inbox is write-only"
    );

    let ui = vol(&c, "ui");
    assert_eq!(ui.rules[0].principal, Principal::Everyone);
    assert_eq!(ui.rules[0].perms, Perms::HTML | Perms::GET);
    assert!(
        !ui.rules[0].perms.contains(Perms::READ),
        "/ui must not be listable"
    );
}

#[test]
fn flags_inherit_global_defaults() {
    let c = cfg();
    for v in &c.volumes {
        assert!(v.flags.index && v.flags.tags, "{}", v.vpath);
        assert_eq!(v.flags.rescan, Some(Duration::from_secs(86400)));
        assert_eq!(v.flags.min_free, Some(16 << 30));
    }
    assert_eq!(
        vol(&c, "").flags.unlist.as_ref().map(|p| p.0.as_str()),
        Some("^ui/?$")
    );
    assert_eq!(vol(&c, "ssd").flags.unlist, None);
}

#[test]
fn global_options() {
    let g = cfg().global;
    assert_eq!(g.name, "Homelab");
    assert!(g.trusted_proxies.contains("10.0.2.1".parse().unwrap()));
    assert!(!g.trusted_proxies.contains("10.0.2.7".parse().unwrap()));
    assert!(matches!(g.trusted_proxies, TrustedProxies::Nets(ref n) if n.len() == 1));
    assert_eq!(g.idp.user_headers, ["remote-user"]);
    assert_eq!(g.idp.group_header.as_deref(), Some("remote-groups"));
    assert_eq!(g.idp_admins, [UserName::new("admin").unwrap()]);
    assert!(g.basic_auth_last && g.upload_times_public && g.log.quiet);
    assert!(matches!(
        g.legacy_hash,
        LegacyHashAlg::Argon2 {
            t: 3,
            m_mib: 256,
            p: 4,
            version: 19
        }
    ));
    assert_eq!(g.shares, Some(VPath::parse("share").unwrap()));
    assert_eq!(
        g.share_site.as_deref(),
        Some("https://files.example.org/ui/#/")
    );
    assert!(g.wopi.enabled);
    assert_eq!(g.wopi.api_url.as_deref(), Some("http://copyparty:3923"));
    assert_eq!(g.log.file.as_deref(), Some("/cfg/log/%Y-%m%d.log"));
    assert_eq!(g.thumbs, fp_config::global::Thumbs::default());
    // no-robots / force-js / spinner are stock-HTML cosmetics: now accepted-but-ignored (see
    // warnings_are_exactly_the_known_ones); the config still loads with them present.
}

#[test]
fn accounts_and_groups_keep_the_secret_out_of_debug() {
    let c = cfg();
    assert_eq!(c.accounts.len(), 1);
    assert!(matches!(c.accounts[0].secret, Secret::Plain(_)));
    assert!(
        !format!("{c:?}").contains("fixture-password"),
        "Debug must redact passwords"
    );
    let admin = UserName::new("admin").unwrap();
    assert_eq!(
        c.groups_of(&admin).map(|g| g.as_str()).collect::<Vec<_>>(),
        ["admin"]
    );
}

/// The exact set of warnings: a new one means an option silently stopped (or started) mattering.
#[test]
fn warnings_are_exactly_the_known_ones() {
    let mut w: Vec<String> = cfg()
        .warnings
        .iter()
        .map(|w| match &w.kind {
            WarningKind::NotImplemented { key, .. } => format!("not-implemented {key}"),
            WarningKind::Overridden { key, .. } => format!("overridden {key}"),
            other => format!("{other:?}"),
        })
        .collect();
    w.sort();
    assert_eq!(
        w,
        [
            "not-implemented force_js",
            "not-implemented no_robots",
            "not-implemented spinner",
            "not-implemented th_extract",
            "not-implemented th_r_vips",
            "not-implemented z",
            "overridden rproxy"
        ]
    );
}
