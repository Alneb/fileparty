//! What someone pastes into the Downloads page, turned into requests: links (one per line),
//! magnet links and info hashes, and `curl`, `wget` or `aria2c` commands as a browser's "Copy as
//! cURL" writes them. A command is only read, never run: the options that describe the request
//! are taken over, harmless ones are skipped, and one that would touch the server's own files or
//! change where the connection goes is refused by name.

use serde::{Deserialize, Serialize};

/// Longest accepted text.
pub const MAX_TEXT: usize = 256 << 10;
/// Most downloads one text may start.
pub const MAX_ITEMS: usize = 500;

/// One HTTP(S) or FTP request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub url: String,
    /// Empty = GET, or POST with a body.
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub body: Option<String>,
    /// `-F name=value` text fields (sent as multipart/form-data).
    #[serde(default)]
    pub form: Vec<(String, String)>,
    /// `user:password`
    #[serde(default)]
    pub user: Option<String>,
    /// `-k`: the certificate is not checked.
    #[serde(default)]
    pub insecure: bool,
    /// The file name the command asked for.
    #[serde(default)]
    pub name: Option<String>,
    /// Bytes a second at most.
    #[serde(default)]
    pub limit: Option<u64>,
    /// How many connections at most (aria2).
    #[serde(default)]
    pub connections: Option<u8>,
    /// `sha-256=<hex>` or the like, checked at the end (aria2).
    #[serde(default)]
    pub checksum: Option<String>,
}

/// What the page's form can add to a link.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Extras {
    pub referer: String,
    pub agent: String,
    pub cookie: String,
    pub user: String,
    pub password: String,
    /// `Name: value`, one a line.
    pub headers: String,
    /// The server's certificate is not checked.
    pub insecure: bool,
    /// 1 to 16.
    pub connections: Option<u8>,
    /// MD5, SHA-1, SHA-256 or SHA-512, in hex.
    pub checksum: String,
}

impl Extras {
    /// Adds them to a request; what is empty changes nothing. A request's own header of the same
    /// name gives way.
    pub fn apply(&self, r: &mut Request) -> Result<(), String> {
        let own = [
            ("Referer", &self.referer),
            ("User-Agent", &self.agent),
            ("Cookie", &self.cookie),
        ];
        let mut set: Vec<(String, String)> = own
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.trim().to_owned()))
            .filter(|(_, v)| !v.is_empty())
            .collect();
        for l in self
            .headers
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
        {
            let (k, v) = l
                .split_once(':')
                .ok_or_else(|| format!("not a header: {} (Name: value)", clip(l)))?;
            set.push((k.trim().to_owned(), v.trim().to_owned()));
        }
        for (k, v) in set {
            let token = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
            if k.is_empty() || !k.chars().all(token) || v.chars().any(char::is_control) {
                return Err(format!("not a header: {} (Name: value)", clip(&k)));
            }
            r.headers.retain(|(h, _)| !h.eq_ignore_ascii_case(&k));
            r.headers.push((k, v));
        }
        if !self.user.is_empty() {
            let login = format!("{}:{}", self.user, self.password);
            if self.user.contains(':') || login.chars().any(char::is_control) {
                return Err("a user name has no colon and no line breaks".into());
            }
            r.user = Some(login);
        }
        r.insecure |= self.insecure;
        r.connections = self.connections.map(|n| n.clamp(1, 16)).or(r.connections);
        let sum = self.checksum.trim().to_ascii_lowercase();
        if !sum.is_empty() {
            let kind = match sum.len() {
                32 => "md5",
                40 => "sha-1",
                64 => "sha-256",
                128 => "sha-512",
                _ => "",
            };
            if kind.is_empty() || !sum.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err("the checksum is not MD5, SHA-1, SHA-256 or SHA-512 in hex".into());
            }
            if r.needs_curl() {
                return Err(
                    "a checksum cannot be checked together with a login, cookies or a form".into(),
                );
            }
            r.checksum = Some(format!("{kind}={sum}"));
        }
        Ok(())
    }
}

impl Request {
    /// Needs curl: aria2 cannot send a body, and it repeats every header (a cookie, a login) to
    /// whatever host a redirect leads to, where curl drops them.
    pub fn needs_curl(&self) -> bool {
        const PRIVATE: [&str; 3] = ["authorization", "cookie", "accept-encoding"];
        self.body.is_some()
            || !self.form.is_empty()
            || self.user.is_some()
            || !(self.method.is_empty() || self.method == "GET")
            || self
                .headers
                .iter()
                .any(|(k, _)| PRIVATE.contains(&k.to_ascii_lowercase().as_str()))
    }

    /// The URL as it may be shown and logged: without a password in it.
    pub fn shown_url(&self) -> String {
        shown_url(&self.url)
    }
}

/// `url` without its `user:password@`.
pub fn shown_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    match rest[..end].rfind('@') {
        Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
        None => url.to_owned(),
    }
}

/// One thing to download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Http(Box<Request>),
    /// A magnet link, or the address of a `.torrent`.
    Torrent(String),
}

/// Why a part of the text is not a download.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Refused(pub String);

fn refuse<T>(why: impl Into<String>) -> Result<T, Refused> {
    Err(Refused(why.into()))
}

/// Every download in `text`, each with its own verdict.
pub fn parse(text: &str) -> Vec<Result<Item, Refused>> {
    if text.len() > MAX_TEXT {
        return vec![refuse("too much text at once (256 KiB at most)")];
    }
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() && out.len() <= MAX_ITEMS {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ';');
        let line_end = rest.find('\n').unwrap_or(rest.len());
        let line = rest[..line_end].trim();
        let line = line.strip_prefix("$ ").unwrap_or(line);
        if line.is_empty() {
            rest = &rest[line_end..];
            continue;
        }
        if line.starts_with('#') {
            rest = &rest[line_end..];
            continue;
        }
        let first = line.split_whitespace().next().unwrap_or("");
        if matches!(first, "curl" | "curl.exe" | "wget" | "aria2c") {
            let from = rest.find(first).unwrap_or(0);
            let (words, used) = shell_words(&rest[from..]);
            rest = &rest[from + used..];
            match words {
                Ok(w) => match command(&w) {
                    Ok(items) => out.extend(items.into_iter().map(Ok)),
                    Err(e) => out.push(Err(e)),
                },
                Err(e) => out.push(Err(e)),
            }
        } else {
            out.push(link(line));
            rest = &rest[line_end..];
        }
    }
    if out.len() > MAX_ITEMS {
        return vec![refuse(format!("at most {MAX_ITEMS} downloads at once"))];
    }
    out
}

/// A plain line: a link, a magnet link or an info hash.
fn link(s: &str) -> Result<Item, Refused> {
    let s = s
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(s);
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("magnet:") {
        if s.chars().any(|c| c.is_whitespace() || c.is_control()) || !lower.contains("xt=urn:bt") {
            return refuse("not a BitTorrent magnet link");
        }
        return Ok(Item::Torrent(s.to_owned()));
    }
    let hex = s.bytes().all(|b| b.is_ascii_hexdigit());
    let base32 = s
        .bytes()
        .all(|b| b.is_ascii_alphabetic() || (b'2'..=b'7').contains(&b));
    if (s.len() == 40 && hex) || (s.len() == 32 && base32) {
        return Ok(Item::Torrent(format!("magnet:?xt=urn:btih:{s}")));
    }
    let url = url(s)?;
    let path = url.split(['?', '#']).next().unwrap_or("");
    if path.to_ascii_lowercase().ends_with(".torrent") {
        return Ok(Item::Torrent(url));
    }
    Ok(Item::Http(Box::new(Request {
        url,
        ..Request::default()
    })))
}

/// A checked address: a known scheme, a host, no blanks. Characters a browser would encode are
/// encoded.
fn url(s: &str) -> Result<String, Refused> {
    let s = s.trim();
    let (scheme, rest) = match s.split_once("://") {
        Some((a, b)) => (a.to_ascii_lowercase(), b),
        // `example.com/file.zip`: what people type
        None if s
            .split('/')
            .next()
            .is_some_and(|h| h.contains('.') && !h.contains([' ', '@', ':'])) =>
        {
            ("https".to_owned(), s)
        }
        None => {
            return refuse(format!(
                "not a link, a magnet link or a curl command: {}",
                clip(s)
            ));
        }
    };
    if !matches!(scheme.as_str(), "http" | "https" | "ftp") {
        return refuse(format!("{scheme}: links cannot be downloaded here"));
    }
    if rest
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return refuse(format!("the link has a blank in it: {}", clip(s)));
    }
    let host = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    if host.rsplit('@').next().is_none_or(str::is_empty) {
        return refuse("the link has no server name");
    }
    // the part after `#` is the browser's own
    let rest = rest.split('#').next().unwrap_or("");
    let mut out = format!("{scheme}://");
    for c in rest.chars() {
        if c.is_ascii() && !matches!(c, '"' | '<' | '>' | '^' | '`' | '{' | '|' | '}') {
            out.push(c);
        } else {
            let mut b = [0; 4];
            for x in c.encode_utf8(&mut b).bytes() {
                out.push_str(&format!("%{x:02X}"));
            }
        }
    }
    Ok(out)
}

fn clip(s: &str) -> String {
    let mut t: String = s.chars().take(80).collect();
    if t.len() < s.len() {
        t.push('…');
    }
    t
}

/// The words of one shell command, as a POSIX shell splits them, and how many bytes it took (up
/// to an unquoted newline, `;`, or a free-standing `&`). Nothing is expanded: `$x` stays `$x`.
fn shell_words(s: &str) -> (Result<Vec<String>, Refused>, usize) {
    let mut words = Vec::new();
    let mut cur: Option<String> = None;
    let mut it = s.char_indices().peekable();
    let line_from = |i: usize| i + s[i..].find('\n').unwrap_or(s.len() - i);
    while let Some((i, c)) = it.next() {
        match c {
            '\\' => match it.next() {
                Some((_, '\n')) | None => {}
                Some((_, '\r')) => {
                    it.next_if(|&(_, n)| n == '\n');
                }
                Some((_, n)) => cur.get_or_insert_default().push(n),
            },
            '\'' => {
                let w = cur.get_or_insert_default();
                loop {
                    match it.next() {
                        Some((_, '\'')) => break,
                        Some((_, n)) => w.push(n),
                        None => return (refuse("the command has an open quote"), s.len()),
                    }
                }
            }
            '$' if it.peek().is_some_and(|&(_, n)| n == '\'') => {
                it.next();
                match ansi_c(&mut it) {
                    Some(t) => cur.get_or_insert_default().push_str(&t),
                    None => return (refuse("the command has an open quote"), s.len()),
                }
            }
            '"' => {
                let w = cur.get_or_insert_default();
                loop {
                    match it.next() {
                        Some((_, '"')) => break,
                        Some((_, '\\')) => match it.next() {
                            Some((_, '\n')) => {}
                            Some((_, n)) if matches!(n, '"' | '\\' | '$' | '`') => w.push(n),
                            Some((_, n)) => {
                                w.push('\\');
                                w.push(n);
                            }
                            None => return (refuse("the command has an open quote"), s.len()),
                        },
                        Some((_, n)) => w.push(n),
                        None => return (refuse("the command has an open quote"), s.len()),
                    }
                }
            }
            '^' if it
                .peek()
                .is_some_and(|&(_, n)| matches!(n, '"' | '\r' | '\n')) =>
            {
                return (
                    refuse("this is a Windows command: choose \"Copy as cURL (bash)\" instead"),
                    s.len(),
                );
            }
            '\n' | ';' => {
                words.extend(cur.take());
                return (Ok(words), i + 1);
            }
            '&' if cur.is_none() || it.peek().is_none_or(|&(_, n)| n.is_whitespace()) => {
                words.extend(cur.take());
                return (Ok(words), i + 1);
            }
            '|' | '>' | '<' if cur.is_none() => {
                return (
                    refuse(format!(
                        "only the curl command itself, please (it has a `{c}`)"
                    )),
                    line_from(i),
                );
            }
            c if c.is_whitespace() => words.extend(cur.take()),
            c => cur.get_or_insert_default().push(c),
        }
    }
    words.extend(cur);
    (Ok(words), s.len())
}

/// The rest of a `$'…'` string.
fn ansi_c(it: &mut std::iter::Peekable<std::str::CharIndices<'_>>) -> Option<String> {
    // bytes, because `\xC3\xA9` is one character
    fn push(out: &mut Vec<u8>, c: char) {
        out.extend(c.encode_utf8(&mut [0; 4]).as_bytes());
    }
    let mut out: Vec<u8> = Vec::new();
    loop {
        match it.next()?.1 {
            '\'' => return Some(String::from_utf8_lossy(&out).into_owned()),
            '\\' => match it.next()?.1 {
                'n' => out.push(b'\n'),
                'r' => out.push(b'\r'),
                't' => out.push(b'\t'),
                'x' => out.push(hex(it, 2)? as u8),
                'u' => push(&mut out, char::from_u32(hex(it, 4)?)?),
                'U' => push(&mut out, char::from_u32(hex(it, 8)?)?),
                c => push(&mut out, c),
            },
            c => push(&mut out, c),
        }
    }
}

fn hex(it: &mut std::iter::Peekable<std::str::CharIndices<'_>>, most: usize) -> Option<u32> {
    let mut v = None;
    for _ in 0..most {
        let Some((_, c)) = it.next_if(|(_, c)| c.is_ascii_hexdigit()) else {
            break;
        };
        v = Some(v.unwrap_or(0) * 16 + c.to_digit(16)?);
    }
    v
}

/// What an option of one of the commands means here.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Opt {
    Method,
    Header,
    Agent,
    Referer,
    Cookie,
    User,
    /// Body text; `true`: percent-encoded first (`--data-urlencode`).
    Data(bool),
    Json,
    Form,
    /// `-G`: the data goes into the address.
    Get,
    Insecure,
    Compressed,
    Name,
    Url,
    /// Says nothing about the request; the number of values it takes.
    Skip(u8),
    /// Not taken over, and why.
    Refuse(&'static str),
}

const LOCAL: &str = "it reads or writes files on the server";
const ROUTE: &str = "it changes where the connection goes";

fn curl_opt(name: &str) -> Option<Opt> {
    Some(match name {
        "-X" | "--request" => Opt::Method,
        "-H" | "--header" => Opt::Header,
        "-A" | "--user-agent" => Opt::Agent,
        "-e" | "--referer" => Opt::Referer,
        "-b" | "--cookie" => Opt::Cookie,
        "-u" | "--user" => Opt::User,
        "-d" | "--data" | "--data-raw" | "--data-ascii" | "--data-binary" => Opt::Data(false),
        "--data-urlencode" => Opt::Data(true),
        "--json" => Opt::Json,
        "-F" | "--form" | "--form-string" => Opt::Form,
        "-G" | "--get" => Opt::Get,
        "-k" | "--insecure" => Opt::Insecure,
        "--compressed" => Opt::Compressed,
        "-o" | "--output" => Opt::Name,
        "--url" => Opt::Url,
        "-O"
        | "--remote-name"
        | "--remote-name-all"
        | "-J"
        | "--remote-header-name"
        | "-L"
        | "--location"
        | "-s"
        | "--silent"
        | "-S"
        | "--show-error"
        | "-f"
        | "--fail"
        | "--fail-with-body"
        | "-v"
        | "--verbose"
        | "-i"
        | "--include"
        | "--show-headers"
        | "-#"
        | "--progress-bar"
        | "-g"
        | "--globoff"
        | "-N"
        | "--no-buffer"
        | "-4"
        | "--ipv4"
        | "-6"
        | "--ipv6"
        | "-0"
        | "--http1.0"
        | "--http1.1"
        | "--http2"
        | "--http2-prior-knowledge"
        | "--http3"
        | "-1"
        | "--tlsv1"
        | "--tlsv1.2"
        | "--tlsv1.3"
        | "--create-dirs"
        | "--retry-connrefused"
        | "--retry-all-errors"
        | "--no-progress-meter"
        | "--path-as-is"
        | "--tcp-nodelay"
        | "--ssl-no-revoke"
        | "--no-keepalive"
        | "--basic"
        | "-Z"
        | "--parallel"
        | "-R"
        | "--remote-time" => Opt::Skip(0),
        "-m" | "--max-time" | "--connect-timeout" | "--retry" | "--retry-delay"
        | "--retry-max-time" | "--limit-rate" | "-C" | "--continue-at" | "-w" | "--write-out"
        | "--max-redirs" | "-y" | "--speed-time" | "-Y" | "--speed-limit" | "--max-filesize"
        | "--keepalive-time" | "--ciphers" | "--tls13-ciphers" | "--curves" | "--parallel-max" => {
            Opt::Skip(1)
        }
        "-K"
        | "--config"
        | "-T"
        | "--upload-file"
        | "-c"
        | "--cookie-jar"
        | "-D"
        | "--dump-header"
        | "-n"
        | "--netrc"
        | "--netrc-file"
        | "-E"
        | "--cert"
        | "--key"
        | "--cacert"
        | "--capath"
        | "--trace"
        | "--trace-ascii"
        | "--output-dir"
        | "--stderr"
        | "--unix-socket"
        | "--abstract-unix-socket" => Opt::Refuse(LOCAL),
        "-x" | "--proxy" | "--socks5" | "--socks5-hostname" | "--socks4" | "--preproxy"
        | "--resolve" | "--connect-to" | "--interface" | "--doh-url" | "--dns-servers"
        | "--location-trusted" => Opt::Refuse(ROUTE),
        "-I" | "--head" => Opt::Refuse("it asks for the headers only, not the file"),
        "-r" | "--range" => Opt::Refuse("it asks for a part of the file only"),
        _ => return None,
    })
}

fn wget_opt(name: &str) -> Option<Opt> {
    Some(match name {
        "--method" => Opt::Method,
        "--header" => Opt::Header,
        "-U" | "--user-agent" => Opt::Agent,
        "--referer" => Opt::Referer,
        "--post-data" | "--body-data" => Opt::Data(false),
        "--no-check-certificate" => Opt::Insecure,
        "-O" | "--output-document" => Opt::Name,
        "-c"
        | "--continue"
        | "-q"
        | "--quiet"
        | "-nv"
        | "--no-verbose"
        | "-v"
        | "--verbose"
        | "-nc"
        | "--no-clobber"
        | "-N"
        | "--timestamping"
        | "--content-disposition"
        | "--show-progress"
        | "-4"
        | "-6"
        | "-b"
        | "--background"
        | "--no-cookies"
        | "--no-cache"
        | "--auth-no-challenge" => Opt::Skip(0),
        "-t"
        | "--tries"
        | "-T"
        | "--timeout"
        | "--limit-rate"
        | "-w"
        | "--wait"
        | "--waitretry"
        | "--progress"
        | "--retry-on-http-error"
        | "--max-redirect" => Opt::Skip(1),
        "-i" | "--input-file" | "-P" | "--directory-prefix" | "-o" | "--output-file"
        | "--load-cookies" | "--save-cookies" | "--post-file" | "--body-file" | "-a"
        | "--append-output" | "--certificate" | "--private-key" | "--ca-certificate" => {
            Opt::Refuse(LOCAL)
        }
        "-r" | "--recursive" | "-m" | "--mirror" | "-p" | "--page-requisites" => {
            Opt::Refuse("whole sites cannot be copied, only single files")
        }
        "-e" | "--execute" => Opt::Refuse(ROUTE),
        _ => return None,
    })
}

fn aria2_opt(name: &str) -> Option<Opt> {
    Some(match name {
        "--header" => Opt::Header,
        "-U" | "--user-agent" => Opt::Agent,
        "--referer" => Opt::Referer,
        "-o" | "--out" => Opt::Name,
        "-c" | "--continue" => Opt::Skip(0),
        "-x"
        | "--max-connection-per-server"
        | "-s"
        | "--split"
        | "-k"
        | "--min-split-size"
        | "-j"
        | "--max-concurrent-downloads"
        | "-m"
        | "--max-tries"
        | "--retry-wait"
        | "-t"
        | "--timeout"
        | "--max-download-limit"
        | "--file-allocation" => Opt::Skip(1),
        "-d" | "--dir" | "-i" | "--input-file" | "--load-cookies" | "--conf-path" | "-l"
        | "--log" | "-T" | "--torrent-file" | "-M" | "--metalink-file" => Opt::Refuse(LOCAL),
        "--all-proxy" | "--http-proxy" | "--https-proxy" => Opt::Refuse(ROUTE),
        _ => return None,
    })
}

/// Splits `words` into `(option, value)` and addresses, for one of the three commands.
fn command(words: &[String]) -> Result<Vec<Item>, Refused> {
    let tool = words.first().map_or("", String::as_str);
    let table: fn(&str) -> Option<Opt> = match tool {
        "wget" => wget_opt,
        "aria2c" => aria2_opt,
        _ => curl_opt,
    };
    let takes = |o: Opt| match o {
        Opt::Get | Opt::Insecure | Opt::Compressed | Opt::Refuse(_) => false,
        Opt::Skip(n) => n > 0,
        _ => true,
    };
    let mut r = Request::default();
    let (mut urls, mut names, mut data) = (Vec::new(), Vec::new(), Vec::new());
    let (mut get, mut json) = (false, false);
    let mut it = words[1..].iter();
    while let Some(w) = it.next() {
        if !w.starts_with('-') || w == "-" {
            urls.push(w.clone());
            continue;
        }
        // `--name=value`, `--name value`, `-Xvalue`, `-X value`, `-sSL`
        let mut opts: Vec<(String, Option<String>)> = Vec::new();
        if w.starts_with("--") {
            match w.split_once('=') {
                Some((n, v)) => opts.push((n.to_owned(), Some(v.to_owned()))),
                None => opts.push((w.clone(), None)),
            }
        } else if table(w).is_some() {
            opts.push((w.clone(), None));
        } else {
            let c: Vec<char> = w.chars().skip(1).collect();
            for (i, ch) in c.iter().enumerate() {
                let n = format!("-{ch}");
                let glued: String = c[i + 1..].iter().collect();
                let has_value = table(&n).is_some_and(takes);
                if has_value && !glued.is_empty() {
                    opts.push((n, Some(glued)));
                    break;
                }
                opts.push((n, None));
            }
        }
        for (name, glued) in opts {
            let Some(o) = table(&name) else {
                return refuse(format!("{tool} {name} is not supported here"));
            };
            let v = match (takes(o), glued) {
                (true, Some(v)) => v,
                (true, None) => match it.next() {
                    Some(v) => v.clone(),
                    None => return refuse(format!("{tool} {name} has no value")),
                },
                (false, _) => String::new(),
            };
            // `@file`: read from the disk of whoever runs the command
            let file = || refuse(format!("{tool} {name} {}: {LOCAL}", clip(&v)));
            match o {
                Opt::Method => r.method = v.to_ascii_uppercase(),
                Opt::Header => match v.split_once(':') {
                    Some((k, x)) if !k.trim().is_empty() => {
                        r.headers.push((k.trim().to_owned(), x.trim().to_owned()));
                    }
                    // `-H "X;"`: a header without a value
                    _ if v.starts_with('@') => return file(),
                    _ => {}
                },
                Opt::Agent => r.headers.push(("User-Agent".into(), v)),
                Opt::Referer => r.headers.push(("Referer".into(), v)),
                Opt::Cookie if v.contains('=') => r.headers.push(("Cookie".into(), v)),
                Opt::Cookie => return file(),
                Opt::User => r.user = Some(v),
                Opt::Data(_) | Opt::Json if v.starts_with('@') && name != "--data-raw" => {
                    return file();
                }
                Opt::Data(false) => data.push(v),
                Opt::Data(true) => data.push(urlencode(&v)),
                Opt::Json => {
                    json = true;
                    data.push(v);
                }
                Opt::Form => match v.split_once('=') {
                    Some((_, x)) if name != "--form-string" && x.starts_with(['@', '<']) => {
                        return file();
                    }
                    Some((k, x)) => r.form.push((k.to_owned(), x.to_owned())),
                    None => return refuse(format!("{tool} {name} needs name=value")),
                },
                Opt::Get => get = true,
                Opt::Insecure => r.insecure = true,
                // asked for by the browser for its own sake; a file is wanted as it is stored
                Opt::Compressed | Opt::Skip(_) => {}
                Opt::Name => names.push(v),
                Opt::Url => urls.push(v),
                Opt::Refuse(why) => {
                    return refuse(format!("{tool} {name} is not supported: {why}"));
                }
            }
        }
    }
    r.headers.retain(|(k, v)| {
        // the tool works these out itself, and `Range` would fetch a part
        let k = k.to_ascii_lowercase();
        !(matches!(
            k.as_str(),
            "host" | "content-length" | "range" | "if-range" | "connection" | "accept-encoding"
        ) || k.starts_with(':')
            || v.is_empty())
    });
    let bad = |s: &str| s.chars().any(|c| matches!(c, '\r' | '\n' | '\0'));
    if r.headers.iter().any(|(k, v)| bad(k) || bad(v))
        || r.user.as_deref().is_some_and(bad)
        || !r.method.bytes().all(|b| b.is_ascii_uppercase())
        || r.form.iter().any(|(k, _)| bad(k) || k.contains('"'))
    {
        return refuse("a header, login or method has a line break or an odd character in it");
    }
    if !data.is_empty() {
        let joined = data.join(if json { "" } else { "&" });
        if get {
            urls = urls
                .iter()
                .map(|u| format!("{u}{}{joined}", if u.contains('?') { '&' } else { '?' }))
                .collect();
        } else {
            let has =
                |r: &Request, n: &str| r.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(n));
            if json {
                for n in ["Content-Type", "Accept"] {
                    if !has(&r, n) {
                        r.headers.push((n.into(), "application/json".into()));
                    }
                }
            }
            r.body = Some(joined);
        }
    }
    if urls.is_empty() {
        return refuse(format!("the {tool} command has no address"));
    }
    let plain = r == Request::default();
    urls.iter()
        .enumerate()
        .map(|(i, u)| {
            let name = names
                .get(i)
                .map(|n| crate::name::clean(n.rsplit('/').next().unwrap_or(n)))
                .filter(|n| !n.is_empty() && n != "null");
            if plain && let Item::Torrent(t) = link(u)? {
                return Ok(Item::Torrent(t));
            }
            Ok(Item::Http(Box::new(Request {
                url: url(u)?,
                name,
                ..r.clone()
            })))
        })
        .collect()
}

/// `--data-urlencode`: `content`, `=content` or `name=content`.
fn urlencode(v: &str) -> String {
    let enc = |s: &str| {
        percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
    };
    match v.split_once('=') {
        Some(("", c)) => enc(c),
        Some((n, c)) => format!("{n}={}", enc(c)),
        None => enc(v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(s: &str) -> Request {
        match parse(s).as_slice() {
            [Ok(Item::Http(r))] => (**r).clone(),
            o => panic!("{s}: {o:?}"),
        }
    }

    fn why(s: &str) -> String {
        match parse(s).as_slice() {
            [Err(e)] => e.0.clone(),
            o => panic!("{s}: {o:?}"),
        }
    }

    #[test]
    fn links_magnets_and_hashes() {
        let t = "https://e.org/a b\n\n# note\nhttp://e.org/x.zip#top\nexample.com/ä.iso\n\
                 magnet:?xt=urn:btih:c12fe1c06bba254a9dc9f519b335aa7c1367a88a&dn=x\n\
                 c12fe1c06bba254a9dc9f519b335aa7c1367a88a\nhttps://e.org/l.torrent?k=1\nfile:///etc/passwd\n";
        let got = parse(t);
        assert!(got[0].as_ref().unwrap_err().0.contains("blank"));
        let u = |i: usize| match got[i].as_ref().unwrap() {
            Item::Http(r) => r.url.clone(),
            Item::Torrent(t) => format!("T {t}"),
        };
        assert_eq!(u(1), "http://e.org/x.zip");
        assert_eq!(u(2), "https://example.com/%C3%A4.iso");
        assert!(u(3).starts_with("T magnet:") && u(3).ends_with("dn=x"));
        assert_eq!(
            u(4),
            "T magnet:?xt=urn:btih:c12fe1c06bba254a9dc9f519b335aa7c1367a88a"
        );
        assert_eq!(u(5), "T https://e.org/l.torrent?k=1");
        assert!(got[6].as_ref().unwrap_err().0.contains("file:"));
        assert_eq!(got.len(), 7);
    }

    #[test]
    fn a_browsers_curl() {
        let r = one(
            "curl 'https://e.org/dl?id=5&x=1' \\\n  -H 'accept: */*' \\\n  -H $'x-q: it\\'s \\u00e9' \\\n  -b 'sid=abc; t=1' \\\n  --data-raw '{\"a\":\"b\"}' \\\n  --compressed",
        );
        assert_eq!(r.url, "https://e.org/dl?id=5&x=1");
        assert_eq!(r.headers[1], ("x-q".into(), "it's é".into()));
        assert_eq!(r.headers[2], ("Cookie".into(), "sid=abc; t=1".into()));
        assert_eq!(r.body.as_deref(), Some("{\"a\":\"b\"}"));
        assert!(r.needs_curl());
    }

    #[test]
    fn short_options_names_and_several_commands() {
        let r = one("curl -sSLo /tmp/out.bin -A 'Agent 1' https://e.org/f?a=1&b=2");
        assert_eq!(r.name.as_deref(), Some("out.bin"));
        assert_eq!(r.url, "https://e.org/f?a=1&b=2");
        assert_eq!(r.headers, [("User-Agent".into(), "Agent 1".into())]);
        assert!(!r.needs_curl());
        let two = parse("curl https://e.org/1 ;\ncurl -XPOST https://e.org/2 &\nhttps://e.org/3");
        assert_eq!(two.len(), 3);
        assert!(matches!(&two[1], Ok(Item::Http(r)) if r.method == "POST"));
        let r = one("wget -c -O a.iso --header='X-Y: z' https://e.org/i");
        assert_eq!((r.name.as_deref(), r.headers.len()), (Some("a.iso"), 1));
        let r = one("aria2c -x16 -s 16 -o b.iso https://e.org/i");
        assert_eq!(r.name.as_deref(), Some("b.iso"));
        assert_eq!(
            one("curl -G -d q=1 --data-urlencode 'n=a b' https://e.org/s").url,
            "https://e.org/s?q=1&n=a%20b"
        );
    }

    #[test]
    fn what_could_touch_the_server_is_refused() {
        for (c, part) in [
            ("curl -d @/etc/passwd https://e.org", "files on the server"),
            (
                "curl -F f=@/etc/passwd https://e.org",
                "files on the server",
            ),
            ("curl -T /etc/passwd https://e.org", "files on the server"),
            ("curl -b jar.txt https://e.org", "files on the server"),
            ("curl -K cfg https://e.org", "files on the server"),
            ("curl -x http://p https://e.org", "connection goes"),
            (
                "curl --resolve e.org:443:127.0.0.1 https://e.org",
                "connection goes",
            ),
            ("curl --frobnicate https://e.org", "not supported"),
            ("curl https://e.org | sh", "itself"),
            ("curl 'https://e.org", "open quote"),
            ("curl -H $'A: b\\r\\nHost: x' https://e.org", "line break"),
            ("curl", "no address"),
            ("wget -r https://e.org", "single files"),
        ] {
            assert!(why(c).contains(part), "{c}: {}", why(c));
        }
    }

    #[test]
    fn passwords_are_not_shown() {
        assert_eq!(shown_url("ftp://u:p@h/x@y"), "ftp://h/x@y");
        assert_eq!(shown_url("https://h/a@b"), "https://h/a@b");
    }
}
