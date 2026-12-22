//! The command line, upstream style: `-c FILE`, `-v SRC:DST:PERMS`, `-a USER:PASS`, and any
//! `[global]` option as `-key`, `--key`, `--key=value` or `--key value`. Everything but our own
//! flags becomes config text, read by the same parser as a config file (after the files), so a
//! command line means exactly what the same lines would mean in a config.
//!
//! Config discovery policy (docs/INSTALL.md): a config is used only when named, with `-c` or the
//! `FILEPARTY_CONFIG` environment variable. Nothing is searched for.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use fp_config::Global;

#[derive(Debug, Default, PartialEq)]
pub struct Cli {
    pub configs: Vec<PathBuf>,
    /// Config text built from `-v`, `-a` and the options.
    pub text: String,
    pub volumes: usize,
    pub check_config: bool,
    pub import_shares: Option<PathBuf>,
    pub help: bool,
    pub version: bool,
}

/// What messages call options from the command line.
pub const SOURCE: &str = "command line";

pub const USAGE: &str = "\
fileparty: a file server (upstream copyparty's config and command line)

usage: fileparty [-c CONFIG]... [-v SRC:DST:PERMS]... [-a USER:PASS]... [OPTION]...

  -c PATH             config file, or a folder of *.conf files (repeatable);
                      FILEPARTY_CONFIG=PATH does the same. No config is ever loaded unless named.
  -v SRC:DST:PERMS    share folder SRC at /DST; PERMS are colon-separated, each
                      `PERM[,USER...]` (no users = everyone) or `c,FLAG[=VALUE]` (a volflag).
                      e.g.  -v ~/music:music:r   -v .::rw,alice:r   -v /srv/in:in:w:c,e2ds
  -a USER:PASS        an account (repeatable)
  -p PORT[,PORT]      ports to listen on (default 3923)
  -i IP[,IP]          addresses to listen on (default 127.0.0.1: this machine only)
  --KEY[=VALUE]       any [global] config option, e.g. -e2dsa, --th-mt 4, -lo log/%Y-%m%d.log
  --check-config      print the volumes and warnings, then exit
  --import-shares DB  copy the shares of upstream's shares.db into ours, then exit
  -h, --help          this text
  -V, --version       the version

With no config and no -v, the current folder is shared read-write to anyone who can reach the
server (upstream's default; ours listens on 127.0.0.1 only unless -i says otherwise). With a
config that defines no volumes, or inside a container, nothing is shared: that is a lost or
broken config, not a request to share the working directory.
";

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Cli, String> {
    let mut cli = Cli::default();
    let (mut global, mut accounts, mut vols) = (String::new(), String::new(), String::new());
    let mut it = args.into_iter().map(|a| {
        a.into_string()
            .map_err(|a| format!("argument {a:?} is not UTF-8"))
    });
    while let Some(arg) = it.next() {
        let arg = arg?;
        let mut value = |name: &str| -> Result<String, String> {
            it.next()
                .transpose()?
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "-h" | "--help" => cli.help = true,
            "-V" | "--version" => cli.version = true,
            "-c" | "--config" => cli.configs.push(PathBuf::from(value(&arg)?)),
            "--check-config" => cli.check_config = true,
            "--import-shares" => cli.import_shares = Some(PathBuf::from(value(&arg)?)),
            "-v" => {
                vols.push_str(&volume(&value("-v")?)?);
                cli.volumes += 1;
            }
            "-a" => {
                let v = value("-a")?;
                let (user, pass) = v
                    .split_once(':')
                    .ok_or_else(|| format!("-a {v:?}: expected USER:PASS"))?;
                let line = format!("{user}: {pass}");
                one_line(&line)?;
                let _ = writeln!(accounts, "{line}");
            }
            a if a.starts_with('-') && a.len() > 1 => {
                let key = a.trim_start_matches('-');
                let line = match key.split_once('=') {
                    Some((k, v)) => format!("{k}: {v}"),
                    None if Global::takes_value(key) => format!("{key}: {}", value(a)?),
                    None => key.to_owned(),
                };
                one_line(&line)?;
                let _ = writeln!(global, "{line}");
            }
            a => return Err(format!("unexpected argument {a:?} (options start with -)")),
        }
    }
    if let Some(p) = std::env::var_os("FILEPARTY_CONFIG").filter(|p| !p.is_empty()) {
        cli.configs.insert(0, PathBuf::from(p));
    }
    for (head, body) in [("[global]", global), ("[accounts]", accounts)] {
        if !body.is_empty() {
            let _ = write!(cli.text, "{head}\n{body}");
        }
    }
    cli.text.push_str(&vols);
    Ok(cli)
}

/// A value may not smuggle in a second config line.
fn one_line(s: &str) -> Result<(), String> {
    if s.contains(['\n', '\r']) {
        return Err(format!("{s:?}: line breaks are not allowed in arguments"));
    }
    Ok(())
}

/// `SRC:DST:PERM[:PERM...]` as a config volume section. SRC relative to the working directory.
fn volume(spec: &str) -> Result<String, String> {
    one_line(spec)?;
    let mut parts = spec.split(':');
    let (Some(src), Some(dst)) = (parts.next(), parts.next()) else {
        return Err(format!("-v {spec:?}: expected SRC:DST:PERMS"));
    };
    if src.is_empty() {
        return Err(format!("-v {spec:?}: the folder to share is missing"));
    }
    let src = expand_home(src);
    let src = std::path::absolute(&src).map_err(|e| format!("-v {spec:?}: {e}"))?;
    let (mut accs, mut flags) = (String::new(), String::new());
    for p in parts.filter(|p| !p.is_empty()) {
        let mut items = p.split(',').map(str::trim);
        let perm = items.next().unwrap_or_default();
        let rest: Vec<&str> = items.filter(|s| !s.is_empty()).collect();
        if perm == "c" {
            for f in rest {
                let _ = writeln!(flags, "{}", f.replacen('=', ": ", 1));
            }
        } else if rest.is_empty() {
            let _ = writeln!(accs, "{perm}: *");
        } else {
            let _ = writeln!(accs, "{perm}: {}", rest.join(", "));
        }
    }
    let mut out = format!("[/{}]\n{}\n", dst.trim_matches('/'), src.display());
    if !accs.is_empty() {
        let _ = write!(out, "accs:\n{accs}");
    }
    if !flags.is_empty() {
        let _ = write!(out, "flags:\n{flags}");
    }
    Ok(out)
}

fn expand_home(p: &str) -> PathBuf {
    match (p.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest),
        _ => PathBuf::from(p),
    }
}

/// Upstream's failsafe signal: a container. There a missing volume list means a lost config
/// mount, and sharing the working directory (the image's root) is never what was meant.
pub fn in_container() -> bool {
    Path::new("/.dockerenv").exists()
        || Path::new("/run/.containerenv").exists()
        || std::env::var_os("container").is_some()
}

/// The volume a bare run shares: the working directory, read-write to everyone.
pub fn default_volume(cwd: &Path) -> String {
    format!("[/]\n{}\naccs:\nrw: *\n", cwd.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Cli, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn options_become_config_lines() {
        let c = p(&[
            "-c",
            "a.conf",
            "-p",
            "8080",
            "-e2ds",
            "--th-mt=4",
            "-q",
            "-a",
            "al:pw",
        ])
        .unwrap();
        assert_eq!(c.configs, [PathBuf::from("a.conf")]);
        assert_eq!(
            c.text,
            "[global]\np: 8080\ne2ds\nth-mt: 4\nq\n[accounts]\nal: pw\n"
        );
    }

    #[test]
    fn volumes_upstream_style() {
        let c = p(&["-v", "/srv/m:music:r:rw,alice,bob:c,e2ds:c,nosub"]).unwrap();
        assert_eq!(c.volumes, 1);
        assert_eq!(
            c.text,
            "[/music]\n/srv/m\naccs:\nr: *\nrw: alice, bob\nflags:\ne2ds\nnosub\n"
        );
        let c = p(&["-v", "/srv/x::rw"]).unwrap();
        assert_eq!(c.text, "[/]\n/srv/x\naccs:\nrw: *\n");
        let cwd = std::env::current_dir().unwrap();
        assert!(
            p(&["-v", ".::r"])
                .unwrap()
                .text
                .contains(&cwd.display().to_string())
        );
    }

    #[test]
    fn the_result_is_a_valid_config() {
        let c = p(&[
            "-v",
            "/srv/m:music:r:rw,alice",
            "-a",
            "alice:pw",
            "-p",
            "3999",
        ])
        .unwrap();
        let cfg = fp_config::Config::from_str("command line", &c.text).unwrap();
        assert_eq!(cfg.global.ports, [3999]);
        assert_eq!(cfg.volumes.len(), 1);
        let d = fp_config::Config::from_str("default", &default_volume(Path::new("/tmp"))).unwrap();
        assert_eq!(d.volumes.len(), 1);
    }

    #[test]
    fn refused() {
        assert!(p(&["-v", "nocolon"]).is_err());
        assert!(p(&["-a", "nopass"]).is_err());
        assert!(p(&["-p"]).is_err(), "value missing");
        assert!(p(&["stray"]).is_err());
        assert!(p(&["--name=a\n[/]"]).is_err(), "no smuggled lines");
    }
}
