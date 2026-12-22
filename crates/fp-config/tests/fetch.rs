//! The Downloads page's options.

use fp_config::{Config, FetchLan, Secret};

fn load(opts: &str) -> Result<fp_config::Global, fp_config::ConfigError> {
    let cfg = format!("[global]\n{opts}[/]\n  /srv\n  accs:\n    r: *\n");
    Config::from_str("t.conf", &cfg).map(|c| c.global)
}

#[test]
fn fetch_options() {
    let f = load(
        "  fetch\n  fetch-accs: al, bo\n  fetch-dir: /in/new\n  fetch-max: 5\n  fetch-maxsize: 2g\n\
         \x20 fetch-lan: 192.168.1.0/24, 10.0.0.9\n  fetch-qbt: http://qb:8080\n  fetch-qbt-user: me\n\
         \x20 fetch-qbt-pw: file:/run/pw\n  fetch-qbt-map: /in=/downloads/, /tv=/tv\n",
    )
    .unwrap()
    .fetch;
    assert!(f.enabled && f.accounts == ["al", "bo"] && f.at_once == 5);
    assert_eq!(f.max_size, Some(2 << 30));
    assert!(matches!(&f.lan, FetchLan::Nets(n) if n.len() == 2));
    assert_eq!(f.qbt_password, Some(Secret::File("/run/pw".into())));
    let map: Vec<_> = f
        .qbt_folders
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    assert_eq!(map, [("in", "/downloads"), ("tv", "/tv")]);
    assert!(!load("").unwrap().fetch.enabled, "off unless asked for");
    for bad in [
        "fetch-max: 0",
        "fetch-qbt: qb:8080",
        "fetch-qbt-map: /in",
        "fetch-lan: x",
    ] {
        assert!(load(&format!("  {bad}\n")).is_err(), "{bad}");
    }
}
