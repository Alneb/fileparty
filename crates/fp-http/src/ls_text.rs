//! The text flavours of a folder listing (upstream `tx_ls`): `?ls=t` (or `txt`) is plain text
//! with comma-grouped sizes, `?ls=v` is the same coloured for a terminal (VT100), and is what
//! `curl` and `fetch` clients get for a folder when they ask for nothing else. Byte for byte as
//! upstream, so scripts reading either keep working.

use crate::listing::{Entry, Ls};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextStyle {
    Plain,
    Vt100,
}

impl TextStyle {
    /// The `?ls=` values upstream answers as text; anything else (`?ls`, `?ls=j`) is JSON.
    pub fn from_query(v: &str) -> Option<TextStyle> {
        match v {
            "t" | "txt" => Some(TextStyle::Plain),
            "v" => Some(TextStyle::Vt100),
            _ => None,
        }
    }

    /// Upstream's default for a folder requested without `?ls`.
    pub fn for_user_agent(ua: &str) -> Option<TextStyle> {
        (ua.starts_with("curl/") || ua.starts_with("fetch")).then_some(TextStyle::Vt100)
    }
}

pub fn render(ls: &Ls, style: TextStyle) -> String {
    // upstream prints its Python list: `# perms: ['read', 'get']`
    let perms = ls
        .perms
        .iter()
        .map(|p| format!("'{p}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut lines = vec![
        format!("# acct: {}", ls.acct),
        format!("# perms: [{perms}]"),
        format!(
            "# srvinf: {}",
            ls.srvinf.replace("</span> // <span>", " // ")
        ),
    ];
    let entries = || {
        let dirs = ls.dirs.iter().map(|e| (e, true));
        dirs.chain(ls.files.iter().map(|e| (e, false)))
    };
    match style {
        TextStyle::Plain => {
            let biggest = entries().map(|(e, _)| e.sz).max().unwrap_or(0);
            let w = grouped(biggest).len();
            for (e, dir) in entries() {
                let slash = if dir { "/" } else { "" };
                lines.push(format!(
                    "{}  {:>w$}  {}{slash}",
                    e.dt,
                    grouped(e.sz),
                    e.name
                ));
            }
        }
        TextStyle::Vt100 => {
            for (e, dir) in entries() {
                let name = if dir {
                    format!("\x1b[94m{}/", e.name)
                } else {
                    e.name.clone()
                };
                lines.push(format!(
                    "\x1b[0;7;36m{}{}\x1b[0m {name}",
                    vt_date(e),
                    vt_size(e.sz)
                ));
            }
        }
    }
    let mut out = lines.join("\n");
    out.push_str(match style {
        TextStyle::Plain => "\n",
        TextStyle::Vt100 => "\n\x1b[0m",
    });
    out
}

/// `1234567` → `1,234,567` (Python `{:,}`).
fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `2023-11-14 22:13:20` with upstream's alternating attributes per field.
fn vt_date(e: &Entry) -> String {
    let f: Vec<&str> = e.dt.split(['-', ' ', ':']).collect();
    let [y, mo, d, h, mi, s] = f[..] else {
        return e.dt.clone();
    };
    format!("\x1b[7m{y}\x1b[27m{mo}{d}\x1b[0;1m{h}\x1b[0;36m{mi}\x1b[0m{s}")
}

/// Terse human size, coloured by unit (upstream `humansize(sz, True)` + `ctab`).
fn vt_size(sz: u64) -> String {
    let h = humansize_terse(sz);
    let colour = match h.chars().last() {
        Some('B') => 6,
        Some('K') => 5,
        Some('M') => 1,
        Some('G') => 3,
        _ => 0,
    };
    format!("\x1b[0;3{colour}m {h:>5}")
}

/// Upstream's `humansize`: the first four characters of Python's float text (`1.0`, `2.5`,
/// `123.4…`), a trailing dot dropped, then the unit — its letter when `terse` (`2.5K`), else
/// ` KiB` (`2.5 KiB`, the "X free of Y" line).
pub(crate) fn humansize(sz: u64, terse: bool) -> String {
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    let unit = |u: usize| {
        if terse { &UNITS[u][..1] } else { UNITS[u] }
    };
    let sep = if terse { "" } else { " " };
    if sz < 1024 {
        return format!("{sz}{sep}{}", unit(0));
    }
    let (mut f, mut u) = (sz as f64, 0);
    while f >= 1024.0 && u < UNITS.len() - 1 {
        f /= 1024.0;
        u += 1;
    }
    // f64's Debug text is the shortest round-trip form with a `.0` on integers, as Python's str
    let txt = format!("{f:?}");
    let head = txt.get(..4).unwrap_or(&txt).trim_end_matches('.');
    format!("{head}{sep}{}", unit(u))
}

fn humansize_terse(sz: u64) -> String {
    humansize(sz, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_as_upstream() {
        // expected values from upstream's humansize(sz, True) and "{:,}".format(sz)
        assert_eq!(humansize_terse(0), "0B");
        assert_eq!(humansize_terse(1023), "1023B");
        assert_eq!(humansize_terse(1024), "1.0K");
        assert_eq!(humansize_terse(2560), "2.5K");
        assert_eq!(humansize_terse(10 * 1024), "10.0K");
        assert_eq!(
            humansize_terse(126_464),
            "123K",
            "123.5 → `123.` → dot dropped"
        );
        assert_eq!(humansize_terse(1_048_575), "1023K");
        assert_eq!(humansize_terse(5 << 30), "5.0G");
        assert_eq!(humansize_terse(u64::MAX), "16.0E");
        assert_eq!(humansize(512, false), "512 B");
        assert_eq!(humansize(15 << 30, false), "15.0 GiB");
        assert_eq!(humansize(1_900_000_000_000, false), "1.72 TiB");
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }

    #[test]
    fn styles() {
        assert_eq!(TextStyle::from_query("txt"), Some(TextStyle::Plain));
        assert_eq!(TextStyle::from_query("v"), Some(TextStyle::Vt100));
        assert_eq!(TextStyle::from_query(""), None);
        assert_eq!(
            TextStyle::for_user_agent("curl/8.9.1"),
            Some(TextStyle::Vt100)
        );
        assert_eq!(TextStyle::for_user_agent("Mozilla/5.0"), None);
    }
}
