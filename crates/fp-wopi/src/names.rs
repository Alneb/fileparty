//! PUT_RELATIVE target names: the editor's suggestion (UTF-7, RFC 2152, as MS-WOPI requires
//! for `X-WOPI-SuggestedTarget` / `X-WOPI-RelativeTarget`), reduced to a safe file name, and
//! the ` (1)`, ` (2)` … numbering that keeps an existing file from ever being overwritten.
//! (No UTF-7 crate is available offline; the decoder is ~40 lines.)

use base64::Engine;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unusable target name")]
pub struct BadName;

/// Decode UTF-7; `None` if it is not valid UTF-7.
pub fn utf7_decode(s: &str) -> Option<String> {
    let b64 = |c: char| c.is_ascii_alphanumeric() || c == '+' || c == '/';
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if !c.is_ascii() {
            return None;
        }
        if c != '+' {
            out.push(c);
            continue;
        }
        let mut run = String::new();
        while let Some(&d) = it.peek() {
            if !b64(d) {
                break;
            }
            run.push(d);
            it.next();
        }
        if it.peek() == Some(&'-') {
            it.next(); // the explicit end of the run is not part of the text
        }
        if run.is_empty() {
            out.push('+'); // "+-"
            continue;
        }
        let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(run.as_bytes())
            .or_else(|_| {
                // leftover bits that do not make a whole byte are allowed: drop them
                let keep = run.len() * 6 / 8 * 8 / 6;
                base64::engine::general_purpose::STANDARD_NO_PAD.decode(&run.as_bytes()[..keep])
            })
            .ok()?;
        if bytes.len() % 2 != 0 {
            return None;
        }
        let units: Vec<u16> = bytes
            .chunks(2)
            .map(|p| u16::from_be_bytes([p[0], p[1]]))
            .collect();
        out.push_str(&String::from_utf16(&units).ok()?);
    }
    Some(out)
}

/// The file name for a PUT_RELATIVE: the editor's suggestion (UTF-7, else taken as is), its
/// last path segment only; a suggestion that is only an extension (`.docx`) goes on the
/// original's stem (`legacy.doc` → `legacy.docx`).
pub fn relative_target(suggested: &str, original: &str) -> Result<String, BadName> {
    let raw = utf7_decode(suggested).unwrap_or_else(|| suggested.to_owned());
    let name = raw.replace('\\', "/");
    let name = name.rsplit('/').next().unwrap_or("").trim();
    let is_ext = name.strip_prefix('.').is_some_and(|e| {
        (1..=16).contains(&e.len()) && e.chars().all(|c| c.is_ascii_alphanumeric())
    });
    let name = if is_ext {
        let stem = original.rsplit_once('.').map_or(original, |(s, _)| s);
        format!("{stem}{name}")
    } else {
        name.to_owned()
    };
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > 255
        || name.chars().any(|c| c == '\0' || c.is_control())
    {
        return Err(BadName);
    }
    Ok(name)
}

/// The `n`-th alternative to `name`: `report (2).docx`.
pub fn numbered(name: &str, n: u32) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf7() {
        assert_eq!(utf7_decode("plain.docx").as_deref(), Some("plain.docx"));
        assert_eq!(utf7_decode("a+-b").as_deref(), Some("a+b"));
        // RFC 2152 examples
        assert_eq!(
            utf7_decode("Hi Mom -+Jjo--!").as_deref(),
            Some("Hi Mom -☺-!")
        );
        assert_eq!(utf7_decode("+ZeVnLIqe-").as_deref(), Some("日本語"));
        assert_eq!(utf7_decode("A+ImIDkQ.").as_deref(), Some("A≢Α."));
        assert_eq!(
            utf7_decode("Inform+AOE-tica.docx").as_deref(),
            Some("Informática.docx")
        );
        assert_eq!(utf7_decode("ñ"), None);
    }

    #[test]
    fn targets() {
        assert_eq!(
            relative_target(".docx", "legacy.doc").unwrap(),
            "legacy.docx"
        );
        assert_eq!(relative_target(".docx", "noext").unwrap(), "noext.docx");
        assert_eq!(
            relative_target("../../etc/x.docx", "a.doc").unwrap(),
            "x.docx"
        );
        assert_eq!(relative_target("C:\\t\\y.docx", "a.doc").unwrap(), "y.docx");
        assert_eq!(
            relative_target("Inform+AOE-tica.docx", "a.doc").unwrap(),
            "Informática.docx"
        );
        for bad in ["", "..", "a/", "x\u{1}y.docx"] {
            assert_eq!(relative_target(bad, "a.doc"), Err(BadName), "{bad:?}");
        }
        assert_eq!(numbered("r.docx", 2), "r (2).docx");
        assert_eq!(numbered("noext", 1), "noext (1)");
        assert_eq!(numbered(".hidden", 1), ".hidden (1)");
    }
}
