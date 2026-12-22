//! File names for downloads: from `Content-Disposition`, else from the address.

use percent_encoding::percent_decode_str;

/// Longest name made here, in bytes (room is left for the suffix of a second copy).
const MAX: usize = 200;

/// `s` as a safe single file name: no separators or control characters, no leading dots or
/// outer blanks, cut (before its extension) when too long. May be empty.
pub fn clean(s: &str) -> String {
    let t: String = s
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let t = t.trim().trim_start_matches('.').trim();
    if t.len() <= MAX {
        return t.to_owned();
    }
    let ext = t
        .rfind('.')
        .map(|i| &t[i..])
        .filter(|e| e.len() <= 12)
        .unwrap_or("");
    let mut cut = MAX - ext.len();
    while !t.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{ext}", &t[..cut])
}

/// The last part of the address' path; `download` when it has none.
pub fn from_url(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let last = path
        .split_once('/')
        .map_or("", |(_, p)| p)
        .rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or("");
    let n = clean(&percent_decode_str(last).decode_utf8_lossy());
    if n.is_empty() { "download".into() } else { n }
}

/// The name in the last answer of a dump of response headers (redirects come before it).
pub fn from_headers(dump: &str) -> Option<String> {
    let last = dump.rfind("HTTP/").map_or(dump, |i| &dump[i..]);
    let v = last.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("content-disposition")
            .then(|| v.trim())
    })?;
    let mut plain = None;
    for part in split_params(v).into_iter().skip(1) {
        let Some((k, x)) = part.split_once('=') else {
            continue;
        };
        let x = x.trim();
        match k.trim().to_ascii_lowercase().as_str() {
            "filename*" => {
                let mut p = x.splitn(3, '\'');
                let (cs, _, enc) = (p.next()?, p.next(), p.next());
                if cs.eq_ignore_ascii_case("utf-8")
                    && let Some(e) = enc
                {
                    let n = clean(&percent_decode_str(e).decode_utf8_lossy());
                    if !n.is_empty() {
                        return Some(n);
                    }
                }
            }
            "filename" => {
                let x = match x.strip_prefix('"') {
                    Some(q) => q.strip_suffix('"').unwrap_or(q).replace("\\\"", "\""),
                    None => x.to_owned(),
                };
                plain = Some(clean(&percent_decode_str(&x).decode_utf8_lossy()));
            }
            _ => {}
        }
    }
    plain.filter(|n| !n.is_empty())
}

/// `v` split at `;` outside quotes.
fn split_params(v: &str) -> Vec<&str> {
    let (mut out, mut from, mut quoted, mut esc) = (Vec::new(), 0, false, false);
    for (i, c) in v.char_indices() {
        match c {
            _ if esc => esc = false,
            '\\' if quoted => esc = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                out.push(&v[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&v[from..]);
    out
}

/// The `Content-Length` of the last answer in a dump of response headers.
pub fn length(dump: &str) -> Option<u64> {
    let last = &dump[dump.rfind("HTTP/")?..];
    last.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse().ok())?
    })
}

/// The whole file's size from `Content-Range: bytes 5-9/10`, in the last answer.
pub fn range_total(dump: &str) -> Option<u64> {
    let last = &dump[dump.rfind("HTTP/")?..];
    last.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("content-range")
            .then(|| v.rsplit('/').next()?.trim().parse().ok())?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(from_url("https://e.org/a/b%20c.zip?x=/y"), "b c.zip");
        assert_eq!(from_url("https://e.org/a/"), "a");
        assert_eq!(from_url("https://e.org"), "download");
        assert_eq!(from_url("https://e.org/..%2f..%2fetc"), "_.._etc");
        assert_eq!(clean("../../x"), "_.._x");
        assert_eq!(clean(" .bashrc "), "bashrc");
        let long = clean(&format!("{}.tar", "é".repeat(200)));
        assert!(long.len() <= MAX && long.ends_with(".tar"));
    }

    #[test]
    fn dispositions() {
        let h = |v: &str| {
            format!(
                "HTTP/1.1 302 Found\r\nContent-Disposition: attachment; filename=no\r\nContent-Length: 1\r\n\r\nHTTP/2 200 \r\ncontent-disposition: {v}\r\ncontent-length: 77\r\n\r\n"
            )
        };
        assert_eq!(
            from_headers(&h("attachment; filename=\"a; b.zip\"")).unwrap(),
            "a; b.zip"
        );
        assert_eq!(
            from_headers(&h("attachment; filename=x; filename*=UTF-8''%C3%A9.pdf")).unwrap(),
            "é.pdf"
        );
        assert_eq!(
            from_headers(&h("attachment; filename=\"../../e\"")).unwrap(),
            "_.._e"
        );
        assert_eq!(from_headers(&h("inline")), None);
        assert_eq!(length(&h("inline")), Some(77));
    }
}
