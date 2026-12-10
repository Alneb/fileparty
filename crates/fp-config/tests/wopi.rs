//! WOPI options: upstream's names, typed here.

use std::time::Duration;

use fp_config::{Config, WopiCrt};

fn global(opts: &str) -> fp_config::Global {
    let cfg = format!("[global]\n{opts}[/]\n  /srv\n  accs:\n    r: *\n");
    Config::from_str("t.conf", &cfg).unwrap().global
}

#[test]
fn wopi_options() {
    let g = global(
        "  wopi\n  wopi-url: https://office.example/\n  wopi-api: http://cp:3923\n\
         \x20 wopi-urls: Files.LAN=https://office.lan\n  wopi-accs: al, bo\n\
         \x20 wopi-crt: /etc/ca.pem\n  wopi-crt-icn\n  wopi-ttl: 600\n  wopi-wdel\n  wopi-gate\n",
    );
    let w = &g.wopi;
    assert!(w.enabled && w.write_needs_delete && w.gate);
    assert_eq!(w.ttl, Duration::from_secs(600));
    assert_eq!(w.crt, WopiCrt::CaFile("/etc/ca.pem".into()));
    assert_eq!(w.client_url_for("files.lan"), Some("https://office.lan"));
    assert_eq!(w.client_url_for("FILES.LAN"), Some("https://office.lan"));
    assert_eq!(w.client_url_for("other"), Some("https://office.example/"));
    assert!(w.allows("al") && w.allows("bo") && !w.allows("*") && !w.allows("cy"));

    let d = global("  wopi\n  wopi-crt: no\n");
    assert_eq!(d.wopi.crt, WopiCrt::Insecure);
    assert!(!d.wopi.gate, "no gate unless asked for");
    assert_eq!(d.wopi.ttl, Duration::from_secs(1800));
    assert!(d.wopi.allows("*"), "no wopi-accs: everyone with access");
    assert!(Config::from_str("t.conf", "[global]\n  wopi-ttl: 0\n").is_err());
    assert!(Config::from_str("t.conf", "[global]\n  wopi-urls: nohost\n").is_err());
}
