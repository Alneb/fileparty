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

/// The page the browser loads for `?wopi=`: it POSTs the token to the editor URL into a
/// full-window frame (so the token never appears in a URL). Same markup as upstream's
/// `wopi.html`; the script runs under a per-response nonce.
pub fn launch_page(title: &str, frame_url: &str, token: &str, ttl_ms: i64, nonce: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html lang="en" id="ht_wopi"><head><meta charset="utf-8"/><title>{title}</title>
<meta name="viewport" content="width=device-width, initial-scale=1"/><meta name="robots" content="noindex, nofollow">
<style>body,#w{{margin:0;padding:0;border:0;width:100%;height:100%}}body{{width:100vw;height:100vh;overflow:hidden}}</style>
</head><body>
<div style="display:none"><form action="{url}" enctype="multipart/form-data" method="post" target="w" id="submit-form">
<input name="access_token" value="{token}" type="hidden" id="access-token"/>
<input name="access_token_ttl" value="{ttl_ms}" type="hidden" id="access-token_ttl"/>
<input type="submit" value=""/></form></div>
<iframe id="w" name="w" allow="clipboard-read *; clipboard-write *; fullscreen *"></iframe>
<script nonce="{nonce}">document.getElementById("submit-form").submit();</script>
</body></html>
"#,
        title = esc(title),
        url = esc(frame_url),
        token = esc(token),
        nonce = esc(nonce),
    )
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

        let p = launch_page("<x>.docx", "https://o/e?&WOPISrc=a\"b", "TOK", 5, "N0");
        assert!(p.contains("<title>&lt;x&gt;.docx</title>"));
        assert!(p.contains(r#"action="https://o/e?&amp;WOPISrc=a&quot;b""#));
        assert!(p.contains(r#"<script nonce="N0">"#));
    }
}
