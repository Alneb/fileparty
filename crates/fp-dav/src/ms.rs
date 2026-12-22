//! Response bodies: the PROPFIND multistatus (built incrementally so large folders can be
//! streamed), the PROPPATCH refusal, and LOCK's lockdiscovery.

use std::fmt::Write;
use std::time::SystemTime;

use quick_xml::escape::escape;

use crate::lock::Lock;
use crate::xml::{DAV, PropFind, PropName};

const HEAD: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n";

/// One resource, as the HTTP layer saw it.
#[derive(Debug, Clone)]
pub struct Resource {
    /// Absolute, percent-encoded path; folders end in `/`.
    pub href: String,
    pub name: String,
    pub is_dir: bool,
    pub len: u64,
    pub mtime: SystemTime,
    pub ctype: Option<String>,
    pub etag: Option<String>,
    /// (available, used) bytes, for folders when asked for.
    pub quota: Option<(u64, u64)>,
    /// Active locks on this resource (for `lockdiscovery`).
    pub locks: Vec<Lock>,
}

/// The live properties we have; `allprop` returns all but the RFC 4331 quota ones.
const LIVE: &[&str] = &[
    "displayname",
    "getlastmodified",
    "resourcetype",
    "supportedlock",
    "lockdiscovery",
    "getcontenttype",
    "getcontentlength",
    "getetag",
    "quota-available-bytes",
    "quota-used-bytes",
];

fn in_allprop(name: &str) -> bool {
    !name.starts_with("quota-")
}

/// `fmt_http_date`, clamped: the crate panics before 1970 and at/after year 10000.
fn http_date(t: SystemTime) -> String {
    const MAX: u64 = 253_402_300_799; // 9999-12-31T23:59:59Z
    let secs = t
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        .min(MAX);
    httpdate::fmt_http_date(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
}

/// The value of a live `DAV:` property, `None` if this resource has no such property.
fn value(r: &Resource, name: &str) -> Option<String> {
    Some(match name {
        "displayname" => escape(r.name.as_str()).into_owned(),
        "getlastmodified" => http_date(r.mtime),
        "resourcetype" if r.is_dir => "<D:collection/>".into(),
        "resourcetype" => String::new(),
        "supportedlock" => concat!(
            "<D:lockentry><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockentry>",
            "<D:lockentry><D:lockscope><D:shared/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockentry>"
        )
        .into(),
        "lockdiscovery" => r.locks.iter().map(activelock).collect(),
        "getcontenttype" if !r.is_dir => escape(r.ctype.as_deref()?).into_owned(),
        "getcontentlength" if !r.is_dir => r.len.to_string(),
        "getetag" if !r.is_dir => escape(r.etag.as_deref()?).into_owned(),
        "quota-available-bytes" if r.is_dir => r.quota?.0.to_string(),
        "quota-used-bytes" if r.is_dir => r.quota?.1.to_string(),
        _ => return None,
    })
}

/// An empty element for a property name, with its namespace declared if it is not `DAV:`.
fn empty_el(p: &PropName) -> String {
    if p.ns == DAV {
        format!("<D:{}/>", p.name)
    } else if p.ns.is_empty() {
        format!("<{} xmlns=\"\"/>", p.name)
    } else {
        format!("<X:{} xmlns:X=\"{}\"/>", p.name, escape(p.ns.as_str()))
    }
}

/// The PROPFIND reply, built one resource at a time.
pub struct Multistatus {
    buf: String,
}

impl Default for Multistatus {
    fn default() -> Self {
        Multistatus::new()
    }
}

impl Multistatus {
    pub fn new() -> Multistatus {
        Multistatus {
            buf: format!("{HEAD}<D:multistatus xmlns:D=\"DAV:\">"),
        }
    }

    pub fn add(&mut self, r: &Resource, want: &PropFind) {
        let b = &mut self.buf;
        let _ = write!(
            b,
            "<D:response><D:href>{}</D:href>",
            escape(r.href.as_str())
        );
        let mut found = String::new();
        let mut missing = String::new();
        match want {
            PropFind::PropName => {
                for n in LIVE {
                    if value(r, n).is_some() {
                        let _ = write!(found, "<D:{n}/>");
                    }
                }
            }
            PropFind::AllProp => {
                for n in LIVE.iter().filter(|n| in_allprop(n)) {
                    if let Some(v) = value(r, n) {
                        push_prop(&mut found, n, &v);
                    }
                }
            }
            PropFind::Props(names) => {
                for p in names {
                    match (p.ns == DAV).then(|| value(r, &p.name)).flatten() {
                        Some(v) => push_prop(&mut found, &p.name, &v),
                        None => missing.push_str(&empty_el(p)),
                    }
                }
            }
        }
        if !found.is_empty() || missing.is_empty() {
            let _ = write!(
                b,
                "<D:propstat><D:prop>{found}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>"
            );
        }
        if !missing.is_empty() {
            let _ = write!(
                b,
                "<D:propstat><D:prop>{missing}</D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat>"
            );
        }
        b.push_str("</D:response>");
    }

    /// Take what is built so far when it reached `min` bytes (for streaming).
    pub fn take_if(&mut self, min: usize) -> Option<String> {
        (self.buf.len() >= min).then(|| std::mem::take(&mut self.buf))
    }

    pub fn finish(mut self) -> String {
        self.buf.push_str("</D:multistatus>");
        self.buf
    }
}

fn push_prop(out: &mut String, name: &str, v: &str) {
    if v.is_empty() {
        let _ = write!(out, "<D:{name}/>");
    } else {
        let _ = write!(out, "<D:{name}>{v}</D:{name}>");
    }
}

/// PROPPATCH: we keep no dead properties and the live ones are computed, so every property is
/// refused (upstream does the same; clients carry on).
pub fn proppatch_refused(href: &str, names: &[PropName]) -> String {
    let props: String = names.iter().map(empty_el).collect();
    format!(
        "{HEAD}<D:multistatus xmlns:D=\"DAV:\"><D:response><D:href>{}</D:href><D:propstat><D:prop>{props}</D:prop><D:status>HTTP/1.1 403 Forbidden</D:status></D:propstat></D:response></D:multistatus>",
        escape(href)
    )
}

fn activelock(l: &Lock) -> String {
    let scope = match l.scope {
        crate::xml::Scope::Exclusive => "exclusive",
        crate::xml::Scope::Shared => "shared",
    };
    let owner = match (&l.owner, l.owner_is_href) {
        (None, _) => String::new(),
        (Some(o), true) => format!("<D:owner><D:href>{}</D:href></D:owner>", escape(o.as_str())),
        (Some(o), false) => format!("<D:owner>{}</D:owner>", escape(o.as_str())),
    };
    format!(
        "<D:activelock><D:locktype><D:write/></D:locktype><D:lockscope><D:{scope}/></D:lockscope><D:depth>{}</D:depth>{owner}<D:timeout>Second-{}</D:timeout><D:locktoken><D:href>{}</D:href></D:locktoken><D:lockroot><D:href>{}</D:href></D:lockroot></D:activelock>",
        if l.depth_infinite { "infinity" } else { "0" },
        l.remaining().as_secs(),
        escape(l.token.as_str()),
        escape(l.href.as_str()),
    )
}

/// The LOCK reply body.
pub fn lock_reply(l: &Lock) -> String {
    format!(
        "{HEAD}<D:prop xmlns:D=\"DAV:\"><D:lockdiscovery>{}</D:lockdiscovery></D:prop>",
        activelock(l)
    )
}

/// A `423 Locked` / precondition body naming the lock that blocked the request.
pub fn lock_token_submitted(href: &str) -> String {
    format!(
        "{HEAD}<D:error xmlns:D=\"DAV:\"><D:lock-token-submitted><D:href>{}</D:href></D:lock-token-submitted></D:error>",
        escape(href)
    )
}

/// `Depth: infinity` PROPFIND refused (RFC 4918 9.1).
pub fn finite_depth() -> String {
    format!("{HEAD}<D:error xmlns:D=\"DAV:\"><D:propfind-finite-depth/></D:error>")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> Resource {
        Resource {
            href: "/a/b%20c.txt".into(),
            name: "b c.txt".into(),
            is_dir: false,
            len: 5,
            mtime: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
            ctype: Some("text/plain".into()),
            etag: Some("\"1-5\"".into()),
            quota: None,
            locks: Vec::new(),
        }
    }

    #[test]
    fn allprop_and_named_props() {
        let mut ms = Multistatus::new();
        ms.add(&file(), &PropFind::AllProp);
        let x = ms.finish();
        assert!(x.contains("<D:href>/a/b%20c.txt</D:href>"), "{x}");
        assert!(x.contains("<D:getcontentlength>5</D:getcontentlength>"));
        assert!(x.contains("<D:getlastmodified>Tue, 14 Nov 2023 22:13:20 GMT</D:getlastmodified>"));
        assert!(
            x.contains("<D:resourcetype/>") && x.contains("<D:getetag>&quot;1-5&quot;</D:getetag>")
        );
        assert!(!x.contains("404"), "{x}");
        crate::xml::parse(&x).expect("well-formed");

        let mut ms = Multistatus::new();
        let want = PropFind::Props(vec![
            PropName::dav("getcontentlength"),
            PropName::dav("quota-used-bytes"),
            PropName {
                ns: "urn:x".into(),
                name: "custom".into(),
            },
        ]);
        ms.add(&file(), &want);
        let x = ms.finish();
        assert!(x.contains("<D:prop><D:getcontentlength>5</D:getcontentlength></D:prop><D:status>HTTP/1.1 200 OK"), "{x}");
        assert!(
            x.contains(
                "<D:quota-used-bytes/><X:custom xmlns:X=\"urn:x\"/></D:prop><D:status>HTTP/1.1 404"
            ),
            "{x}"
        );
        crate::xml::parse(&x).expect("well-formed");
    }

    #[test]
    fn folders_and_escaping() {
        let mut ms = Multistatus::new();
        let d = Resource {
            href: "/x/".into(),
            name: "a<&>".into(),
            is_dir: true,
            quota: Some((10, 20)),
            ..file()
        };
        ms.add(
            &d,
            &PropFind::Props(vec![
                PropName::dav("resourcetype"),
                PropName::dav("displayname"),
                PropName::dav("quota-available-bytes"),
                PropName::dav("getcontentlength"),
            ]),
        );
        let x = ms.finish();
        assert!(
            x.contains("<D:resourcetype><D:collection/></D:resourcetype>"),
            "{x}"
        );
        assert!(
            x.contains("<D:displayname>a&lt;&amp;&gt;</D:displayname>"),
            "{x}"
        );
        assert!(
            x.contains("<D:quota-available-bytes>10</D:quota-available-bytes>"),
            "{x}"
        );
        assert!(
            x.contains("<D:getcontentlength/></D:prop><D:status>HTTP/1.1 404"),
            "{x}"
        );
        let r = crate::xml::parse(&x).unwrap();
        assert_eq!(
            r.children[0]
                .child("propstat")
                .unwrap()
                .child("prop")
                .unwrap()
                .child("displayname")
                .unwrap()
                .text,
            "a<&>"
        );
    }
}
