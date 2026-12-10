//! CheckFileInfo (MS-WOPI 3.3.5.1.1) and the launch page that hands the token to the editor.

use serde::Serialize;

/// What we tell the editor about a file and the session's rights.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub struct CheckFileInfo {
    pub base_file_name: String,
    pub owner_id: String,
    pub size: u64,
    pub user_id: String,
    pub user_friendly_name: String,
    /// Changes with every save (mtime in ns + size): editors key their caches on it.
    pub version: String,
    pub last_modified_time: String,
    pub user_can_write: bool,
    pub read_only: bool,
    /// `false` for writers: Euro-Office saves a converted copy (doc → docx) through PUT_RELATIVE.
    pub user_can_not_write_relative: bool,
    pub supports_locks: bool,
    pub supports_get_lock: bool,
    pub supports_extended_lock_length: bool,
    pub supports_update: bool,
    pub supports_rename: bool,
    pub user_can_rename: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_edit_url: Option<String>,
}

/// `LastModifiedTime`: ISO 8601 UTC with seconds, like upstream.
pub fn iso_time(t: std::time::SystemTime) -> String {
    // A time jiff cannot represent (beyond ±9999 years) is reported as the epoch rather than panicking.
    jiff::Timestamp::try_from(t)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

/// Where the editor's gate entry is, on the editor's own host (`wopi-gate`): the reverse
/// proxy there sends it to fileparty's `/.cpr/wopi-enter`.
pub const GATE_ENTER: &str = "/.fp-wopi/enter";
/// The gate cookie (host-only on the editor's host; `__Host-`: Secure, `Path=/`, no Domain).
pub const GATE_COOKIE: &str = "__Host-fp_wopi";

/// How the launch page reaches the editor.
pub enum Launch<'a> {
    /// Straight to the editor URL (no gate in front of the editor).
    Direct,
    /// Through the gate entry (`wopi-gate`): `enter` is [`GATE_ENTER`] on the editor's origin.
    Gated { enter: &'a str, key: &'a str },
}

/// A page that POSTs `fields` to `action` at once: into a full-window frame (`framed`), or
/// replacing itself. Everything is HTML-escaped; the script runs under a per-response nonce.
fn post_page(
    title: &str,
    action: &str,
    enctype: &str,
    fields: &[(&str, &str)],
    framed: bool,
    nonce: &str,
) -> String {
    let inputs: String = fields
        .iter()
        .map(|(k, v)| {
            format!(
                r#"<input name="{k}" value="{v}" type="hidden"/>
"#,
                k = esc(k),
                v = esc(v)
            )
        })
        .collect();
    let (target, frame) = if framed {
        (
            r#" target="w""#,
            r#"<iframe id="w" name="w" allow="clipboard-read *; clipboard-write *; fullscreen *"></iframe>
"#,
        )
    } else {
        ("", "")
    };
    format!(
        r#"<!DOCTYPE html>
<html lang="en" id="ht_wopi"><head><meta charset="utf-8"/><title>{title}</title>
<meta name="viewport" content="width=device-width, initial-scale=1"/><meta name="robots" content="noindex, nofollow">
<style>body,#w{{margin:0;padding:0;border:0;width:100%;height:100%}}body{{width:100vw;height:100vh;overflow:hidden}}</style>
</head><body>
<div style="display:none"><form action="{action}" enctype="{enctype}" method="post"{target} id="submit-form">
{inputs}<input type="submit" value=""/></form></div>
{frame}<script nonce="{nonce}">document.getElementById("submit-form").submit();</script>
</body></html>
"#,
        title = esc(title),
        action = esc(action),
        enctype = esc(enctype),
        nonce = esc(nonce),
    )
}

/// The page the browser loads for `?wopi=`: it POSTs the token to the editor URL into a
/// full-window frame (so the token never appears in a URL). Same markup as upstream's
/// `wopi.html`. Behind a gate it posts to the gate entry instead, with the gate key and the
/// editor URL's path; the entry ([`enter_page`]) sets the cookie and posts on.
pub fn launch_page(
    title: &str,
    frame_url: &str,
    token: &str,
    ttl_ms: i64,
    nonce: &str,
    how: Launch<'_>,
) -> String {
    let ttl = ttl_ms.to_string();
    match how {
        Launch::Direct => post_page(
            title,
            frame_url,
            "multipart/form-data",
            &[("access_token", token), ("access_token_ttl", &ttl)],
            true,
            nonce,
        ),
        Launch::Gated { enter, key } => {
            // the path + query only: the entry posts on to its own origin, never elsewhere
            let to = frame_url
                .split_once("://")
                .and_then(|(_, rest)| rest.find('/').map(|i| &rest[i..]))
                .unwrap_or("/");
            post_page(
                title,
                enter,
                "application/x-www-form-urlencoded",
                &[
                    ("fp_gate", key),
                    ("fp_to", to),
                    ("access_token", token),
                    ("access_token_ttl", &ttl),
                ],
                true,
                nonce,
            )
        }
    }
}

/// The gate entry's answer (on the editor's host, after the cookie is set): POST the token on
/// to the editor at `to` (same origin), replacing this page inside the launch frame. Same
/// fields and encoding as an ungated launch, so the editor sees no difference.
pub fn enter_page(to: &str, token: &str, ttl_ms: &str, nonce: &str) -> String {
    post_page(
        "office",
        to,
        "multipart/form-data",
        &[("access_token", token), ("access_token_ttl", ttl_ms)],
        false,
        nonce,
    )
}

/// Is `to` a path on this origin (the gate entry's redirect target)? Not `//host` or `/\host`
/// (both leave the origin in browsers), no control characters.
pub fn same_origin_path(to: &str) -> bool {
    to.starts_with('/')
        && !to.starts_with("//")
        && !to.starts_with("/\\")
        && !to.chars().any(|c| c.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_json_and_page() {
        let i = CheckFileInfo {
            base_file_name: "a.docx".into(),
            owner_id: "al".into(),
            size: 3,
            user_id: "al".into(),
            user_friendly_name: "al".into(),
            version: "1-3".into(),
            last_modified_time: iso_time(std::time::UNIX_EPOCH),
            user_can_write: true,
            read_only: false,
            user_can_not_write_relative: false,
            supports_locks: true,
            supports_get_lock: true,
            supports_extended_lock_length: true,
            supports_update: true,
            supports_rename: false,
            user_can_rename: false,
            host_edit_url: None,
        };
        let j = serde_json::to_value(&i).unwrap();
        assert_eq!(j["BaseFileName"], "a.docx");
        assert_eq!(j["UserCanNotWriteRelative"], false);
        assert_eq!(j["LastModifiedTime"], "1970-01-01T00:00:00Z");
        assert!(j.get("HostEditUrl").is_none());

        let p = launch_page(
            "<x>.docx",
            "https://o/e?&WOPISrc=a\"b",
            "TOK",
            5,
            "N0",
            Launch::Direct,
        );
        assert!(p.contains("<title>&lt;x&gt;.docx</title>"));
        assert!(p.contains(r#"action="https://o/e?&amp;WOPISrc=a&quot;b""#));
        assert!(p.contains(r#"enctype="multipart/form-data" method="post" target="w""#));
        assert!(p.contains(r#"<input name="access_token" value="TOK""#));
        assert!(p.contains(r#"<input name="access_token_ttl" value="5""#));
        assert!(p.contains(r#"<script nonce="N0">"#));
        assert!(!p.contains("fp_gate"));

        let g = launch_page(
            "a.docx",
            "https://o:8/hosting/wopi/word/edit?&WOPISrc=x",
            "TOK",
            5,
            "N1",
            Launch::Gated {
                enter: "https://o:8/.fp-wopi/enter",
                key: "K<",
            },
        );
        assert!(g.contains(r#"action="https://o:8/.fp-wopi/enter""#));
        assert!(g.contains(r#"<input name="fp_gate" value="K&lt;""#));
        assert!(
            g.contains(r#"<input name="fp_to" value="/hosting/wopi/word/edit?&amp;WOPISrc=x""#)
        );
        assert!(g.contains(r#"<input name="access_token" value="TOK""#));
        assert!(g.contains(r#"target="w""#));

        let e = enter_page("/e?a=1&b", "TOK", "5", "N2");
        assert!(
            e.contains(r#"action="/e?a=1&amp;b" enctype="multipart/form-data" method="post" id"#)
        );
        assert!(
            !e.contains("<iframe"),
            "replaces itself inside the launch frame"
        );
        assert!(!e.contains("fp_gate"), "the key goes no further");

        assert!(same_origin_path("/hosting/wopi?x=//y"));
        for bad in ["", "hosting", "//evil", "/\\evil", "/a\nb", "https://evil/"] {
            assert!(!same_origin_path(bad), "{bad}");
        }
    }
}
