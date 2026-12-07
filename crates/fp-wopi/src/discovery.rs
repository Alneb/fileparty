//! The editor's discovery document (`<wopi-url>/hosting/discovery`): which URL opens which
//! file extension, for editing or viewing.
//!
//! Euro-Office (OnlyOffice) quirks handled here, from the downstream `wopi_patch.py`:
//! - extensions it can only *convert* (doc, xls, ppt, …) have a `convert` action and no `edit`
//!   one: the convert URL is used for editing (the editor converts, then saves the result next
//!   to the original through PUT_RELATIVE);
//! - every `urlsrc` carries WOPI placeholders (`<ui=UI_LLCC&>`); the spec asks hosts to drop the
//!   ones they do not fill, and we fill none.
//!
//! The XML is read with the same rules as WebDAV bodies: no DTD (so no entity tricks), only the
//! predefined entities, a cap on the number of elements; the fetched body is capped too.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fp_config::WopiCrt;
use quick_xml::Reader;
use quick_xml::events::Event;

/// How long a fetched discovery is used before asking the editor again.
const FRESH: Duration = Duration::from_secs(300);
/// If the editor cannot be reached, a discovery this old is still used.
const STALE_OK: Duration = Duration::from_secs(3600);
const MAX_BODY: u64 = 4 << 20;
const MAX_ELEMENTS: usize = 50_000;

#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    #[error("discovery is not usable XML: {0}")]
    Xml(String),
    #[error("discovery has a DTD; refused")]
    Doctype,
    #[error("discovery is too large")]
    TooBig,
    #[error("cannot reach the editor at {url}: {msg}")]
    Fetch { url: String, msg: String },
    #[error("wopi-crt: {0}")]
    Certificate(String),
}

/// What the editor opens a file in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Edit,
    View,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Actions {
    edit: Option<String>,
    view: Option<String>,
    convert: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Discovery {
    by_ext: HashMap<String, Actions>,
}

/// Drop the `<…>` placeholders of a `urlsrc` (they hold `&` separators too).
fn strip_placeholders(u: &str) -> String {
    let mut out = String::with_capacity(u.len());
    let mut depth = 0usize;
    for c in u.chars() {
        match c {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

impl Discovery {
    pub fn parse(xml: &str) -> Result<Discovery, DiscoveryError> {
        let bad = |e: &dyn std::fmt::Display| DiscoveryError::Xml(e.to_string());
        let mut r = Reader::from_str(xml);
        let mut by_ext: HashMap<String, Actions> = HashMap::new();
        let mut count = 0usize;
        loop {
            match r.read_event().map_err(|e| bad(&e))? {
                Event::Start(e) | Event::Empty(e) => {
                    count += 1;
                    if count > MAX_ELEMENTS {
                        return Err(DiscoveryError::TooBig);
                    }
                    if e.local_name().as_ref() != "action" {
                        continue;
                    }
                    let (mut ext, mut name, mut src) = (None, None, None);
                    for a in e.attributes() {
                        let a = a.map_err(|e| bad(&e))?;
                        let v = a
                            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            .map_err(|e| bad(&e))?
                            .into_owned();
                        match a.key.local_name().as_ref() {
                            "ext" => ext = Some(v.to_ascii_lowercase()),
                            "name" => name = Some(v),
                            "urlsrc" => src = Some(strip_placeholders(&v)),
                            _ => {}
                        }
                    }
                    let (Some(ext), Some(name), Some(src)) = (ext, name, src) else {
                        continue;
                    };
                    if ext.is_empty() || src.is_empty() {
                        continue;
                    }
                    let a = by_ext.entry(ext).or_default();
                    let slot = match name.as_str() {
                        "edit" => &mut a.edit,
                        "view" => &mut a.view,
                        "convert" => &mut a.convert,
                        _ => continue,
                    };
                    slot.get_or_insert(src);
                }
                Event::DocType(_) => return Err(DiscoveryError::Doctype),
                Event::Eof => break,
                _ => {}
            }
        }
        for a in by_ext.values_mut() {
            if a.edit.is_none() {
                a.edit = a.convert.clone();
            }
        }
        Ok(Discovery { by_ext })
    }

    /// The editor URL for this extension: `View` falls back to the edit URL (the session is
    /// read-only either way: CheckFileInfo says so and saving is refused).
    pub fn url_for(&self, ext: &str, mode: Mode) -> Option<&str> {
        let a = self.by_ext.get(&ext.to_ascii_lowercase())?;
        match mode {
            Mode::Edit => a.edit.as_deref(),
            Mode::View => a.view.as_deref().or(a.edit.as_deref()),
        }
    }

    /// Extensions the editor can open for editing (convert-only ones included).
    pub fn editable(&self) -> impl Iterator<Item = &str> {
        self.by_ext
            .iter()
            .filter(|(_, a)| a.edit.is_some())
            .map(|(e, _)| e.as_str())
    }
}

/// The URL to load in the launch page's frame: `urlsrc` + `WOPISrc=<our file URL>` + `thm=2`.
/// `thm=2` asks Euro-Office/OnlyOffice for its dark UI theme, so the editor matches fileparty's
/// dark viewer instead of a white page with a blue document accent (other WOPI editors ignore it).
pub fn frame_url(urlsrc: &str, wopi_src: &str) -> String {
    let sep = if urlsrc.ends_with(['?', '&']) {
        ""
    } else if urlsrc.contains('?') {
        "&"
    } else {
        "?"
    };
    let enc: String =
        percent_encoding::utf8_percent_encode(wopi_src, percent_encoding::NON_ALPHANUMERIC)
            .collect();
    format!("{urlsrc}{sep}WOPISrc={enc}&thm=2")
}

/// Fetches discovery documents and keeps them for [`FRESH`].
pub struct Fetcher {
    agent: ureq::Agent,
    cache: Mutex<HashMap<String, (Instant, Arc<Discovery>)>>,
}

impl Fetcher {
    pub fn new(crt: &WopiCrt) -> Result<Fetcher, DiscoveryError> {
        let mut tls = ureq::tls::TlsConfig::builder();
        match crt {
            WopiCrt::System => {}
            WopiCrt::Insecure => tls = tls.disable_verification(true),
            WopiCrt::CaFile(p) => {
                let pem = std::fs::read(p)
                    .map_err(|e| DiscoveryError::Certificate(format!("{}: {e}", p.display())))?;
                let certs: Vec<_> = ureq::tls::parse_pem(&pem)
                    .filter_map(|i| match i {
                        Ok(ureq::tls::PemItem::Certificate(c)) => Some(c.to_owned()),
                        _ => None,
                    })
                    .collect();
                if certs.is_empty() {
                    return Err(DiscoveryError::Certificate(format!(
                        "{}: no certificate in it",
                        p.display()
                    )));
                }
                tls = tls.root_certs(ureq::tls::RootCerts::new_with_certs(&certs));
            }
        }
        let agent = ureq::Agent::config_builder()
            .tls_config(tls.build())
            .timeout_global(Some(Duration::from_secs(15)))
            .build()
            .new_agent();
        Ok(Fetcher {
            agent,
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// The discovery of the editor at `base` (its `wopi-url`); blocking.
    pub fn get(&self, base: &str) -> Result<Arc<Discovery>, DiscoveryError> {
        let base = base.trim_end_matches('/');
        let cached = self.cache.lock().unwrap().get(base).cloned();
        if let Some((at, d)) = &cached
            && at.elapsed() < FRESH
        {
            return Ok(d.clone());
        }
        match self.fetch(base) {
            Ok(d) => {
                let d = Arc::new(d);
                self.cache
                    .lock()
                    .unwrap()
                    .insert(base.to_owned(), (Instant::now(), d.clone()));
                Ok(d)
            }
            Err(e) => match cached {
                Some((at, d)) if at.elapsed() < STALE_OK => {
                    tracing::warn!(
                        "wopi: {e}; using the discovery from {}s ago",
                        at.elapsed().as_secs()
                    );
                    Ok(d)
                }
                _ => Err(e),
            },
        }
    }

    fn fetch(&self, base: &str) -> Result<Discovery, DiscoveryError> {
        let url = format!("{base}/hosting/discovery");
        let err = |msg: String| DiscoveryError::Fetch {
            url: url.clone(),
            msg,
        };
        let mut resp = self
            .agent
            .get(&url)
            .call()
            .map_err(|e| err(e.to_string()))?;
        let body = resp
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_string()
            .map_err(|e| err(e.to_string()))?;
        Discovery::parse(&body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape of Euro-Office's discovery (trimmed): edit for docx, only view+convert for doc.
    pub const SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<wopi-discovery><net-zone name="external-https">
 <app name="Word" favIconUrl="https://office.example/word.ico">
  <action name="view" ext="docx" urlsrc="https://office.example/hosting/wopi/word/view?&amp;&lt;rs=DC_LLCC&amp;&gt;&lt;dchat=DISABLE_CHAT&amp;&gt;"/>
  <action name="edit" ext="docx" default="true" requires="locks,update" urlsrc="https://office.example/hosting/wopi/word/edit?&amp;&lt;rs=DC_LLCC&amp;&gt;"/>
  <action name="view" ext="doc" urlsrc="https://office.example/hosting/wopi/word/view?&amp;&lt;rs=DC_LLCC&amp;&gt;"/>
  <action name="convert" ext="doc" targetext="docx" urlsrc="https://office.example/hosting/wopi/convert-and-edit/doc/docx?&amp;&lt;rs=DC_LLCC&amp;&gt;"/>
  <action name="edit" ext="DOCM" urlsrc="https://office.example/e?x=1"/>
 </app>
</net-zone></wopi-discovery>"#;

    #[test]
    fn euro_office_discovery() {
        let d = Discovery::parse(SAMPLE).unwrap();
        assert_eq!(
            d.url_for("docx", Mode::Edit),
            Some("https://office.example/hosting/wopi/word/edit?&")
        );
        assert_eq!(
            d.url_for("DOCX", Mode::View),
            Some("https://office.example/hosting/wopi/word/view?&")
        );
        // convert-only: the convert URL edits
        assert_eq!(
            d.url_for("doc", Mode::Edit),
            Some("https://office.example/hosting/wopi/convert-and-edit/doc/docx?&")
        );
        // no view action: the edit URL (read-only via CheckFileInfo)
        assert_eq!(
            d.url_for("docm", Mode::View),
            Some("https://office.example/e?x=1")
        );
        assert_eq!(d.url_for("txt", Mode::Edit), None);
        let mut ed: Vec<&str> = d.editable().collect();
        ed.sort();
        assert_eq!(ed, ["doc", "docm", "docx"]);
    }

    #[test]
    fn hostile_discovery_is_refused() {
        let laughs = r#"<?xml version="1.0"?><!DOCTYPE l [<!ENTITY a "aaaa">]><wopi-discovery/>"#;
        assert!(matches!(
            Discovery::parse(laughs),
            Err(DiscoveryError::Doctype)
        ));
        assert!(Discovery::parse("<a><b></a>").is_err());
        let ent =
            r#"<wopi-discovery><action name="edit" ext="x" urlsrc="&ext;"/></wopi-discovery>"#;
        assert!(Discovery::parse(ent).is_err());
    }

    #[test]
    fn frame_urls() {
        let src = "http://cp:3923/wopi/files/AbC-_1";
        assert_eq!(
            frame_url("https://o/e?&", src),
            "https://o/e?&WOPISrc=http%3A%2F%2Fcp%3A3923%2Fwopi%2Ffiles%2FAbC%2D%5F1&thm=2"
        );
        assert!(frame_url("https://o/e?x=1", src).starts_with("https://o/e?x=1&WOPISrc="));
        assert!(frame_url("https://o/e", src).starts_with("https://o/e?WOPISrc="));
        assert_eq!(strip_placeholders("a?<x=Y&>b<z=W&>"), "a?b");
    }
}

/// Property tests (audit §2 parser fuzz pass): the discovery document comes from the editor
/// server over the network, so a broken or hostile one must be answered, never a panic.
#[cfg(test)]
mod prop_tests {
    use proptest::prelude::*;

    use super::*;

    fn piece() -> impl Strategy<Value = String> {
        let known = prop::sample::select(vec![
            "<wopi-discovery>",
            "</wopi-discovery>",
            "<app name=\"W\">",
            "</app>",
            "<action name=\"edit\" ext=\"docx\" urlsrc=\"https://o/e?&amp;&lt;rs=X&amp;&gt;\"/>",
            "<action name=\"view\" ext=\"DOC\" urlsrc=\"https://o/v?\"/>",
            "<action name=\"convert\" ext=\"odt\" urlsrc=\"<<<\"/>",
            "<action ext=\"\" />",
            "<action name=\"edit\" ext=\"x\" urlsrc=\"&bogus;\"/>",
            "<action name='edit' ext=x/>",
            "<!DOCTYPE d [<!ENTITY e \"ZQZ\">]>",
            "<action name=\"edit\" ext=\"e\" urlsrc=\"u&e;\"/>",
            "&amp;",
            "<",
            ">",
            "\"",
            " ",
        ]);
        prop_oneof![5 => known.prop_map(str::to_owned), 1 => any::<String>()]
    }

    /// A real declaration is refused outright (upstream's XML parser would expand it).
    #[test]
    fn doctype_is_refused() {
        let doc = "<!DOCTYPE d [<!ENTITY e \"ZQZ\">]><wopi-discovery/>";
        assert!(matches!(
            Discovery::parse(doc),
            Err(DiscoveryError::Doctype)
        ));
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 2048, ..ProptestConfig::default() })]

        /// Whatever it parses can be asked for every extension it lists, in both modes, and the
        /// frame URL can be built from each.
        #[test]
        fn discovery_answers(doc in prop::collection::vec(piece(), 0..30)) {
            let doc = doc.concat();
            if let Ok(d) = Discovery::parse(&doc) {
                // the DTD's entity (`e` → "ZQZ") is never expanded into a URL; the bytes
                // `<!DOCTYPE` can survive inside a malformed tag (`<<!DOCTYPE …>` is an element
                // to quick-xml), which is harmless: only a real declaration is refused
                for e in d.editable() {
                    for m in [Mode::Edit, Mode::View] {
                        prop_assert!(!d.url_for(e, m).is_some_and(|u| u.contains("ZQZ")));
                    }
                }
                let exts: Vec<String> = d.editable().map(str::to_owned).collect();
                for e in exts {
                    for m in [Mode::Edit, Mode::View] {
                        if let Some(u) = d.url_for(&e, m) {
                            prop_assert!(!u.is_empty());
                            let _ = frame_url(u, "https://files.example/.cpr/wopi/files/x");
                        }
                    }
                }
            }
        }
    }
}
