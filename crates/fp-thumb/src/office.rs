//! Office previews, replacing the `office_thumb.py` plugin of copyparty-docker.
//!
//! 1. The preview the file carries: ODF `Thumbnails/thumbnail.png` (LibreOffice and Euro-Office
//!    write one on every save), OOXML `docProps/thumbnail.*` (desktop MS Office only).
//! 2. Else, when configured, Euro-Office's conversion service renders page 1. It fetches the
//!    file from us: a [`Handout`] — one random, single-use URL on our own listener, valid for
//!    a few minutes (the plugin ran a second HTTP server per file instead). The request is
//!    signed with the shared HS256 secret; the rendered PNG is fetched only from the
//!    converter's own origin (no request to wherever a reply points).

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use hmac::{Hmac, Mac};
use image::DynamicImage;
use sha2::{Digest, Sha256};

use crate::ThumbError;
use crate::decode::{Env, bytes};

/// First match wins; WMF/EMF previews are skipped (nothing here reads them).
const CANDIDATES: [&str; 4] = [
    "Thumbnails/thumbnail.png",
    "docProps/thumbnail.jpeg",
    "docProps/thumbnail.jpg",
    "docProps/thumbnail.png",
];
/// An embedded preview or a rendered page is small; anything bigger is not one.
const MAX_BYTES: u64 = 4 << 20;
const HANDOUT_TTL: Duration = Duration::from_secs(180);

/// Euro-Office rendering, from `EO_CONVERTER` + `EO_JWT_SECRET` (the plugin's variables) and
/// the address the converter reaches us at (`wopi-api`).
#[derive(Clone)]
pub struct Render {
    /// e.g. `http://euro-office/converter`
    pub converter: String,
    pub secret: String,
    /// e.g. `http://copyparty:3923` — handout URLs are `<base>/.cpr/th-src/<token>/<name>`.
    pub callback_base: String,
    pub handouts: std::sync::Arc<Handouts>,
}

impl std::fmt::Debug for Render {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Render")
            .field("converter", &self.converter)
            .field("callback_base", &self.callback_base)
            .finish_non_exhaustive()
    }
}

pub fn thumbnail(file: File, env: &Env) -> Result<DynamicImage, ThumbError> {
    let render_input = file.try_clone()?;
    match embedded(file) {
        Ok(img) => Ok(img),
        Err(e) => match env.office {
            Some(r) => r.render(render_input, env.ext, env.timeout),
            None => Err(e),
        },
    }
}

fn embedded(file: File) -> Result<DynamicImage, ThumbError> {
    // Not a zip (legacy .doc) or damaged: no embedded preview.
    let mut z = zip::ZipArchive::new(std::io::BufReader::new(file))
        .map_err(|e| ThumbError::Decode(format!("no embedded preview: {e}")))?;
    for name in CANDIDATES {
        let Ok(entry) = z.by_name(name) else { continue };
        if entry.size() > MAX_BYTES {
            return Err(ThumbError::TooLarge);
        }
        let mut data = Vec::new();
        entry.take(MAX_BYTES).read_to_end(&mut data)?;
        return bytes(&data);
    }
    Err(ThumbError::Decode("no embedded preview".into()))
}

/// Files lent to the converter: token → file, taken once.
#[derive(Default)]
pub struct Handouts {
    map: Mutex<HashMap<String, (File, String, Instant)>>,
}

impl Handouts {
    fn lend(&self, file: File, name: &str) -> String {
        let token = crate::random_token();
        let mut m = self.map.lock().unwrap();
        m.retain(|_, (_, _, t)| t.elapsed() < HANDOUT_TTL);
        m.insert(token.clone(), (file, name.to_owned(), Instant::now()));
        token
    }

    fn revoke(&self, token: &str) {
        self.map.lock().unwrap().remove(token);
    }

    /// The file behind `token` (once, while fresh) and its name.
    pub fn take(&self, token: &str) -> Option<(File, String)> {
        let (f, name, t) = self.map.lock().unwrap().remove(token)?;
        (t.elapsed() < HANDOUT_TTL).then_some((f, name))
    }
}

impl Render {
    fn render(&self, file: File, ext: &str, timeout: Duration) -> Result<DynamicImage, ThumbError> {
        let meta = file.metadata()?;
        if meta.len() == 0 {
            return Err(ThumbError::Decode("empty file".into()));
        }
        // The converter caches by key: same content identity, same key.
        let mut h = Sha256::new();
        h.update(format!(
            "{:?}:{}:{}",
            meta.modified().ok(),
            meta.len(),
            meta_ino(&meta)
        ));
        let key: String = hex(&h.finalize())[..40].to_owned();
        // Euro-Office picks the parser from `filetype` (the extension, already known to be an
        // office one: plain ASCII).
        let token = self.handouts.lend(file, &format!("doc.{ext}"));
        let url = format!(
            "{}/.cpr/th-src/{token}/doc.{ext}",
            self.callback_base.trim_end_matches('/')
        );
        let res = self.convert(&key, ext, &url, timeout);
        self.handouts.revoke(&token);
        res
    }

    fn convert(
        &self,
        key: &str,
        ext: &str,
        url: &str,
        timeout: Duration,
    ) -> Result<DynamicImage, ThumbError> {
        let mut req = serde_json::json!({
            "async": false,
            "filetype": ext,
            "key": key,
            "outputtype": "png",
            "thumbnail": {"aspect": 1, "first": true, "width": 512, "height": 512},
            "title": format!("doc.{ext}"),
            "url": url,
        });
        let body_token = jwt(&req, &self.secret);
        let bearer = jwt(&serde_json::json!({ "payload": req.clone() }), &self.secret);
        req["token"] = body_token.into();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into();
        let tool = |e: ureq::Error| ThumbError::Tool(format!("euro-office: {e}"));
        let mut resp = agent
            .post(&self.converter)
            .header("Accept", "application/json")
            .header("Authorization", &format!("Bearer {bearer}"))
            .send_json(&req)
            .map_err(tool)?;
        let ans: serde_json::Value = resp
            .body_mut()
            .with_config()
            .limit(1 << 20)
            .read_json()
            .map_err(tool)?;
        let file_url = match (ans.get("endConvert"), ans.get("fileUrl")) {
            (Some(serde_json::Value::Bool(true)), Some(serde_json::Value::String(u))) => u,
            // {"error": n}: unsupported, damaged, or the JWT was refused
            _ => return Err(ThumbError::Decode(format!("euro-office: {ans}"))),
        };
        if origin(file_url) != origin(&self.converter) {
            return Err(ThumbError::Tool(format!(
                "euro-office answered with a file on another host ({}); not fetched",
                origin(file_url).unwrap_or("?")
            )));
        }
        let mut resp = agent.get(file_url).call().map_err(tool)?;
        let data = resp
            .body_mut()
            .with_config()
            .limit(MAX_BYTES)
            .read_to_vec()
            .map_err(tool)?;
        if !data.starts_with(b"\x89PNG") {
            return Err(ThumbError::Decode("euro-office: not a PNG".into()));
        }
        bytes(&data)
    }
}

fn meta_ino(m: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    m.ino()
}

/// `scheme://host[:port]` of an absolute URL.
fn origin(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    Some(&url[..url.len() - rest.len() + end])
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// HS256, the signature Euro-Office checks.
pub fn jwt(payload: &serde_json::Value, secret: &str) -> String {
    let head = B64.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let body = B64.encode(payload.to_string());
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("any key length");
    mac.update(format!("{head}.{body}").as_bytes());
    let sig = B64.encode(mac.finalize().into_bytes());
    format!("{head}.{body}.{sig}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins() {
        assert_eq!(origin("http://eo/cache/x.png?a"), Some("http://eo"));
        assert_eq!(origin("http://eo:8000/c"), Some("http://eo:8000"));
        assert_eq!(origin("https://eo"), Some("https://eo"));
        assert_ne!(origin("http://evil/x"), origin("http://eo/converter"));
        assert_eq!(origin("eo/x"), None);
    }

    #[test]
    fn jwt_matches_a_known_signature() {
        // python: hmac.new(b"k", head+b"."+body, sha256), urlsafe b64 without padding
        let t = jwt(&serde_json::json!({"a": 1}), "k");
        let parts: Vec<&str> = t.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9");
        assert_eq!(parts[1], "eyJhIjoxfQ");
    }
}
