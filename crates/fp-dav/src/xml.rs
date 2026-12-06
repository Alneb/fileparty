//! Request bodies (PROPFIND, PROPPATCH, LOCK) parsed into a tiny namespace-resolved tree.
//!
//! Safety: DTDs are refused outright (no entity definitions, so no billion laughs and no external
//! entities); only the five predefined entities and character references are resolved; nesting
//! is capped. The caller caps the body size.

use quick_xml::NsReader;
use quick_xml::events::Event;
use quick_xml::name::{Namespace, ResolveResult};

pub const DAV: &str = "DAV:";
const MAX_DEPTH: usize = 32;
const MAX_ELEMENTS: usize = 4096;
/// Longest LOCK `<owner>` text we keep and echo back (clients send a name or a URL).
pub const MAX_OWNER: usize = 4096;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum XmlError {
    #[error("malformed XML: {0}")]
    Malformed(String),
    #[error("XML with a DTD is not accepted")]
    Doctype,
    #[error("XML nested too deeply or too large")]
    TooBig,
    #[error("unexpected XML: expected <{0}>")]
    Unexpected(&'static str),
}

/// An element: namespace URI (empty when unbound), local name, direct text, children.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct El {
    pub ns: String,
    pub name: String,
    pub text: String,
    pub children: Vec<El>,
}

impl El {
    pub fn is_dav(&self, name: &str) -> bool {
        self.ns == DAV && self.name == name
    }

    /// The first `DAV:` child called `name`.
    pub fn child(&self, name: &str) -> Option<&El> {
        self.children.iter().find(|c| c.is_dav(name))
    }

    /// All text below this element, concatenated and trimmed.
    pub fn all_text(&self) -> String {
        fn walk(e: &El, out: &mut String) {
            out.push_str(&e.text);
            for c in &e.children {
                walk(c, out);
            }
        }
        let mut s = String::new();
        walk(self, &mut s);
        s.trim().to_owned()
    }
}

fn bad(e: impl std::fmt::Display) -> XmlError {
    XmlError::Malformed(e.to_string())
}

/// Parse a whole document into its root element.
pub fn parse(src: &str) -> Result<El, XmlError> {
    let mut r = NsReader::from_str(src);
    // no trim_text: it would trim the pieces around an entity (`a &amp; b` → `a&b`);
    // `all_text` trims the ends instead
    r.config_mut().expand_empty_elements = true;
    let mut stack: Vec<El> = Vec::new();
    let mut root = None;
    let mut count = 0usize;
    loop {
        let (res, ev) = r.read_resolved_event().map_err(bad)?;
        match ev {
            Event::Start(e) => {
                count += 1;
                if stack.len() >= MAX_DEPTH || count > MAX_ELEMENTS {
                    return Err(XmlError::TooBig);
                }
                if root.is_some() {
                    return Err(bad("content after the root element"));
                }
                let ns = match res {
                    ResolveResult::Bound(Namespace(n)) => n.to_owned(),
                    ResolveResult::Unbound => String::new(),
                    ResolveResult::Unknown(p) => return Err(bad(format!("unknown prefix {p:?}"))),
                };
                let name = e.local_name().as_ref().to_owned();
                stack.push(El {
                    ns,
                    name,
                    ..El::default()
                });
            }
            Event::End(_) => {
                let el = stack.pop().ok_or_else(|| bad("unbalanced end tag"))?;
                match stack.last_mut() {
                    Some(p) => p.children.push(el),
                    None => root = Some(el),
                }
            }
            Event::Text(t) => {
                if let Some(top) = stack.last_mut() {
                    top.text
                        .push_str(&t.xml_content(quick_xml::XmlVersion::Implicit1_0));
                }
            }
            Event::CData(t) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&t.into_inner());
                }
            }
            Event::GeneralRef(g) => {
                let c = match g.resolve_char_ref().map_err(bad)? {
                    Some(c) => c,
                    None => match &*g.into_inner() {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        other => return Err(bad(format!("unknown entity &{other};"))),
                    },
                };
                if let Some(top) = stack.last_mut() {
                    top.text.push(c);
                }
            }
            Event::DocType(_) => return Err(XmlError::Doctype),
            Event::Eof => break,
            _ => {} // declarations, comments, processing instructions
        }
    }
    if !stack.is_empty() {
        return Err(bad("unclosed element"));
    }
    root.ok_or_else(|| bad("empty document"))
}

/// A property name: namespace URI + local name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PropName {
    pub ns: String,
    pub name: String,
}

impl PropName {
    pub fn dav(name: &str) -> PropName {
        PropName {
            ns: DAV.into(),
            name: name.into(),
        }
    }
}

/// What a PROPFIND asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropFind {
    /// `<allprop/>`, or no body at all (RFC 4918 9.1).
    AllProp,
    /// `<propname/>`: names only, no values.
    PropName,
    Props(Vec<PropName>),
}

pub fn propfind(body: &str) -> Result<PropFind, XmlError> {
    if body.trim().is_empty() {
        return Ok(PropFind::AllProp);
    }
    let root = parse(body)?;
    if !root.is_dav("propfind") {
        return Err(XmlError::Unexpected("propfind"));
    }
    if root.child("propname").is_some() {
        return Ok(PropFind::PropName);
    }
    match root.child("prop") {
        Some(p) => Ok(PropFind::Props(
            p.children
                .iter()
                .map(|c| PropName {
                    ns: c.ns.clone(),
                    name: c.name.clone(),
                })
                .collect(),
        )),
        None => Ok(PropFind::AllProp),
    }
}

/// The property names a PROPPATCH tries to set or remove (we store no dead properties, so
/// every one is answered 403).
pub fn proppatch(body: &str) -> Result<Vec<PropName>, XmlError> {
    let root = parse(body)?;
    if !root.is_dav("propertyupdate") {
        return Err(XmlError::Unexpected("propertyupdate"));
    }
    let mut out = Vec::new();
    for op in root
        .children
        .iter()
        .filter(|c| c.is_dav("set") || c.is_dav("remove"))
    {
        for p in op.children.iter().filter(|c| c.is_dav("prop")) {
            out.extend(p.children.iter().map(|c| PropName {
                ns: c.ns.clone(),
                name: c.name.clone(),
            }));
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Exclusive,
    Shared,
}

/// A LOCK request body (`None` for an empty body: a refresh).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockInfo {
    pub scope: Scope,
    /// The owner text (an `<href>`'s content, or plain text), echoed back.
    pub owner: Option<String>,
    pub owner_is_href: bool,
}

pub fn lockinfo(body: &str) -> Result<Option<LockInfo>, XmlError> {
    if body.trim().is_empty() {
        return Ok(None);
    }
    let root = parse(body)?;
    if !root.is_dav("lockinfo") {
        return Err(XmlError::Unexpected("lockinfo"));
    }
    let scope = match root.child("lockscope") {
        Some(s) if s.child("shared").is_some() => Scope::Shared,
        _ => Scope::Exclusive,
    };
    let (owner, owner_is_href) = match root.child("owner") {
        None => (None, false),
        Some(o) => match o.child("href") {
            Some(h) => (Some(h.all_text()), true),
            None => (Some(o.all_text()).filter(|s| !s.is_empty()), false),
        },
    };
    // kept for the lock's lifetime: the body cap alone would allow 128 KiB per lock
    if owner.as_ref().is_some_and(|o| o.len() > MAX_OWNER) {
        return Err(XmlError::TooBig);
    }
    Ok(Some(LockInfo {
        scope,
        owner,
        owner_is_href,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn propfind_bodies() {
        assert_eq!(propfind("").unwrap(), PropFind::AllProp);
        let b = r#"<?xml version="1.0"?><a:propfind xmlns:a="DAV:" xmlns:z="urn:x">
            <a:prop><a:getcontentlength/><z:custom/></a:prop></a:propfind>"#;
        assert_eq!(
            propfind(b).unwrap(),
            PropFind::Props(vec![
                PropName::dav("getcontentlength"),
                PropName {
                    ns: "urn:x".into(),
                    name: "custom".into()
                }
            ])
        );
        let b = r#"<propfind xmlns="DAV:"><propname/></propfind>"#;
        assert_eq!(propfind(b).unwrap(), PropFind::PropName);
        let b = r#"<D:propfind xmlns:D="DAV:"><D:allprop/></D:propfind>"#;
        assert_eq!(propfind(b).unwrap(), PropFind::AllProp);
        assert!(propfind("<x/>").is_err());
    }

    #[test]
    fn dtds_and_unknown_entities_are_refused() {
        let laughs = r#"<?xml version="1.0"?><!DOCTYPE l [<!ENTITY a "aaaa"><!ENTITY b "&a;&a;">]>
            <propfind xmlns="DAV:"><prop>&b;</prop></propfind>"#;
        assert_eq!(propfind(laughs).unwrap_err(), XmlError::Doctype);
        let ext = r#"<propfind xmlns="DAV:"><prop>&xxe;</prop></propfind>"#;
        assert!(matches!(propfind(ext), Err(XmlError::Malformed(_))));
        let deep = "<a>".repeat(100) + &"</a>".repeat(100);
        assert_eq!(parse(&deep).unwrap_err(), XmlError::TooBig);
    }

    #[test]
    fn lock_bodies() {
        let b = r#"<?xml version="1.0" encoding="utf-8" ?>
<D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope>
<D:locktype><D:write/></D:locktype><D:owner><D:href>alice &amp; co</D:href></D:owner></D:lockinfo>"#;
        let li = lockinfo(b).unwrap().unwrap();
        assert_eq!(li.scope, Scope::Exclusive);
        assert_eq!(li.owner.as_deref(), Some("alice & co"));
        assert!(li.owner_is_href);
        assert_eq!(lockinfo("  ").unwrap(), None);
        let b = r#"<lockinfo xmlns="DAV:"><lockscope><shared/></lockscope><owner>bob</owner></lockinfo>"#;
        let li = lockinfo(b).unwrap().unwrap();
        assert_eq!(
            (li.scope, li.owner.as_deref()),
            (Scope::Shared, Some("bob"))
        );
    }

    #[test]
    fn long_lock_owners_are_refused() {
        let body = |n: usize| {
            format!(
                r#"<lockinfo xmlns="DAV:"><lockscope><shared/></lockscope><owner>{}</owner></lockinfo>"#,
                "a".repeat(n)
            )
        };
        assert!(lockinfo(&body(MAX_OWNER)).is_ok());
        assert_eq!(
            lockinfo(&body(MAX_OWNER + 1)).unwrap_err(),
            XmlError::TooBig
        );
    }

    #[test]
    fn proppatch_names() {
        let b = r#"<D:propertyupdate xmlns:D="DAV:" xmlns:Z="urn:schemas-microsoft-com:">
            <D:set><D:prop><Z:Win32LastModifiedTime>x</Z:Win32LastModifiedTime></D:prop></D:set>
            <D:remove><D:prop><D:displayname/></D:prop></D:remove></D:propertyupdate>"#;
        let names = proppatch(b).unwrap();
        assert_eq!(names.len(), 2);
        assert_eq!(names[1], PropName::dav("displayname"));
    }
}

/// Property tests (audit §2 parser fuzz pass): request bodies are client-controlled, so the
/// parser must answer every input, and what it accepts stays inside its size limits.
#[cfg(test)]
mod prop_tests {
    use proptest::prelude::*;

    use super::*;

    /// Markup pieces that reach the interesting paths: namespaces, entities, CDATA, DOCTYPE.
    fn piece() -> impl Strategy<Value = String> {
        let known = prop::sample::select(vec![
            "<D:propfind xmlns:D=\"DAV:\">",
            "</D:propfind>",
            "<D:prop>",
            "</D:prop>",
            "<D:allprop/>",
            "<D:propname/>",
            "<D:lockinfo xmlns:D=\"DAV:\">",
            "</D:lockinfo>",
            "<D:owner>",
            "</D:owner>",
            "<D:href>",
            "</D:href>",
            "<x:y xmlns:x=\"urn:x\">",
            "</x:y>",
            "<q:z>",
            "<a>",
            "</a>",
            "<a/>",
            "&amp;",
            "&lt;",
            "&#x41;",
            "&#0;",
            "&#xD800;",
            "&#99999999;",
            "&bogus;",
            "&",
            "<![CDATA[x]]>",
            "<![CDATA[",
            "<!-- c -->",
            "<?pi x?>",
            "&e;",
            "<!DOCTYPE a [<!ENTITY e \"ZQZ\">]>",
            "<?xml version=\"1.0\"?>",
            "text",
            " ",
            "<",
            ">",
            "\"",
            "xmlns=\"\"",
        ]);
        prop_oneof![5 => known.prop_map(str::to_owned), 1 => any::<String>()]
    }

    fn depth(e: &El) -> usize {
        1 + e.children.iter().map(depth).max().unwrap_or(0)
    }

    fn count(e: &El) -> usize {
        1 + e.children.iter().map(count).sum::<usize>()
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 4096, ..ProptestConfig::default() })]

        #[test]
        fn bodies_parse_within_limits(body in prop::collection::vec(piece(), 0..40)) {
            let body = body.concat();
            if let Ok(root) = parse(&body) {
                prop_assert!(depth(&root) <= MAX_DEPTH && count(&root) <= MAX_ELEMENTS);
                // A DTD is never interpreted: the entity it declares (`e` → "ZQZ", a marker no
                // other piece contains) never turns up as text. The bytes `<!DOCTYPE` alone can
                // survive inside a malformed tag such as `<<!DOCTYPE …>`, which quick-xml reads
                // as an element (and quick-xml never expands DTD entities anyway).
                prop_assert!(!root.all_text().contains("ZQZ"), "{body}");
            }
            // the request-level readers on top answer too
            let _ = propfind(&body);
            let _ = proppatch(&body);
            if let Ok(Some(l)) = lockinfo(&body) {
                prop_assert!(l.owner.as_ref().is_none_or(|o| o.len() <= MAX_OWNER));
            }
        }
    }

    /// Nesting far past the limit is refused early (no deep recursion when the tree is
    /// dropped or walked: it is never built).
    #[test]
    fn deep_and_wide_bodies_are_refused() {
        let deep = "<a>".repeat(100_000) + &"</a>".repeat(100_000);
        assert!(matches!(parse(&deep), Err(XmlError::TooBig)));
        let wide = format!("<a>{}</a>", "<b/>".repeat(MAX_ELEMENTS + 1));
        assert!(matches!(parse(&wide), Err(XmlError::TooBig)));
    }
}
