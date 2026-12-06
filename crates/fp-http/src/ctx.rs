//! Per-request context: decoded path, query, identity, and the cookie to send back.

use std::net::SocketAddr;
use std::sync::{Arc, LazyLock};

use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, header};
use fp_auth::{Presented, Via};
use fp_vfs::{Identity, Perms, VPath};
use percent_encoding::percent_decode_str;

use crate::Snapshot;
use crate::error::ApiError;

/// copyparty's query string: ordered `key[=value]` pairs; keys without a value are flags
/// (`?ls&dots`). Values are percent-decoded; `+` stays `+` (upstream's `unquotep`).
#[derive(Debug, Default)]
pub struct Query(Vec<(String, String)>);

/// Upstream refuses more than 12 params; so do we.
const MAX_PARAMS: usize = 12;

/// Bounds credential checks that may run argon2. `fp_auth::password` already caps the hashes
/// themselves, but its waiters are *blocking-pool threads*: a flood of wrong passwords from
/// many /64s could park all 512 of tokio's blocking threads inside that queue and stall every
/// other file operation. Taking a permit before `spawn_blocking` keeps the wait in async tasks.
/// Four times the hash slots leaves the rest of the pool free.
///
/// Only requests that present a password take a permit ([`hash_permit`]): gating every request
/// let ~4×CPU concurrent wrong passwords stall anonymous and session-cookie traffic too.
static AUTH_GATE: LazyLock<tokio::sync::Semaphore> = LazyLock::new(|| {
    tokio::sync::Semaphore::new(fp_auth::password::hash_slots().saturating_mul(4).max(8))
});

/// A permit for one credential check; see [`AUTH_GATE`].
pub(crate) async fn auth_permit() -> tokio::sync::SemaphorePermit<'static> {
    AUTH_GATE
        .acquire()
        .await
        .expect("the auth gate is never closed")
}

/// A permit when this request's credential check may run argon2 (see
/// [`fp_auth::may_hash`]), `None` for the cheap cases (session cookie, token, anonymous).
async fn hash_permit(
    url_pw: Option<&str>,
    headers: &HeaderMap,
) -> Option<tokio::sync::SemaphorePermit<'static>> {
    let header = |k: &str| headers.get(k).and_then(|v| v.to_str().ok());
    if fp_auth::may_hash(url_pw, &header) {
        Some(auth_permit().await)
    } else {
        None
    }
}

impl Query {
    pub fn parse(raw: Option<&str>) -> Result<Query, ApiError> {
        let mut out = Vec::new();
        for part in raw.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            let dec = |s: &str| {
                percent_decode_str(s)
                    .decode_utf8()
                    .map(|c| c.into_owned())
                    .map_err(|_| ApiError::BadRequest("query is not UTF-8"))
            };
            let (k, v) = (dec(k)?.to_ascii_lowercase(), dec(v)?);
            if k.chars().chain(v.chars()).any(|c| c.is_control()) {
                return Err(ApiError::BadRequest("control character in query"));
            }
            out.push((k, v));
        }
        if out.len() > MAX_PARAMS {
            return Err(ApiError::BadRequest("too many query parameters"));
        }
        Ok(Query(out))
    }

    /// `?…` as it may be logged: passwords (`pw`) and WOPI access tokens are left out
    /// (upstream logs both, so anyone reading the log could sign in / open the document).
    pub fn loggable(&self) -> String {
        const SECRET: [&str; 2] = [fp_auth::PW_PARAM, "access_token"];
        // One buffer: this runs for every logged request; a String per key and value plus a
        // join was the avoidable part.
        let mut out = String::new();
        for (k, v) in self.0.iter().filter(|(k, _)| !SECRET.contains(&k.as_str())) {
            out.push(if out.is_empty() { '?' } else { '&' });
            out.extend(percent_encoding::utf8_percent_encode(
                k,
                crate::listing::QUOTEP,
            ));
            if !v.is_empty() {
                out.push('=');
                out.extend(percent_encoding::utf8_percent_encode(
                    v,
                    crate::listing::QUOTEP,
                ));
            }
        }
        out
    }

    pub fn has(&self, k: &str) -> bool {
        self.0.iter().any(|(a, _)| a == k)
    }

    pub fn get(&self, k: &str) -> Option<&str> {
        self.0.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str())
    }
}

/// What the response should do with the session cookie.
#[derive(Default)]
pub enum CookieOut {
    #[default]
    Keep,
    /// Send this token (a new session, or the same one refreshed), living `max_age`.
    Set {
        token: String,
        max_age: std::time::Duration,
    },
    Clear,
}

/// Which part of the URL space a request is in. It decides how the request may authenticate,
/// and so what [`Ctx::id`] can be (docs/SECURITY.md §51, docs/REFACTOR-shares-path.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Realm {
    /// Everything outside the share prefix: accounts, sessions, IdP headers, API tokens.
    Main,
    /// Under the share prefix: an anonymous visitor, who can at most unlock this one share
    /// with its password. `key` is the path segment after the prefix as sent (`""` for the
    /// prefix itself; it may name no share at all).
    Share { key: String },
}

/// Who a request is, as either realm's authentication found it.
struct Who {
    id: Identity,
    via: Via,
    cookie: CookieOut,
    unlock_cookie: Option<HeaderValue>,
    client_ip: std::net::IpAddr,
    ip_source: fp_auth::client_ip::IpSource,
}

/// Accounts: `?pw=`, `PW:`, Basic, the session cookie, IdP headers, API tokens.
async fn who_main(
    snap: &Arc<Snapshot>,
    headers: &HeaderMap,
    peer: SocketAddr,
    url_pw: Option<String>,
    cookie_name: &'static str,
) -> Result<Who, ApiError> {
    let _permit = hash_permit(url_pw.as_deref(), headers).await;
    let s2 = snap.clone();
    let h2 = headers.clone();
    // A browser navigation that signed in with a password gets a session, so the password
    // does not have to ride along in every URL afterwards. API calls (fetch, curl) do not.
    let navigation = headers
        .get("sec-fetch-dest")
        .is_some_and(|v| v == "document");
    let res = tokio::task::spawn_blocking(move || {
        let cookie = cookie_value(&h2, cookie_name).or_else(|| cookie_value(&h2, "cppwd"));
        let header = |k: &str| h2.get(k).and_then(|v| v.to_str().ok());
        let p = Presented {
            peer: peer.ip(),
            url_pw: url_pw.as_deref(),
            cookie: cookie.as_deref(),
            header: &header,
        };
        let a = s2.auth.authenticate(&p)?;
        // decided here, on the blocking pool: a new session is a database write
        let out = match (a.via, &a.identity.user, a.cookie) {
            (Via::Password, Some(u), _) if navigation => {
                CookieOut::issued(&s2.auth.login(u.clone()))
            }
            (_, _, fp_auth::CookieAction::Clear) => CookieOut::Clear,
            (_, _, fp_auth::CookieAction::Refresh(max_age)) => match cookie {
                Some(token) => CookieOut::Set { token, max_age },
                None => CookieOut::Keep,
            },
            (_, _, fp_auth::CookieAction::Keep) => CookieOut::Keep,
        };
        Ok::<_, fp_auth::AuthError>((a, out))
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?;
    let (a, cookie) = res.map_err(ApiError::from)?;
    Ok(Who {
        id: a.identity,
        via: a.via,
        cookie,
        unlock_cookie: None,
        client_ip: a.client_ip,
        ip_source: a.ip_source,
    })
}

/// A share visitor: anonymous, plus the visited share if its password or unlock cookie is
/// given. The session cookie is never read and never touched here.
async fn who_visitor(
    snap: &Arc<Snapshot>,
    headers: &HeaderMap,
    peer: SocketAddr,
    url_pw: Option<String>,
    key: &str,
    https: bool,
) -> Result<Who, ApiError> {
    let share = snap.vfs.shares().get(key).filter(|s| s.pw.is_some());
    let unlock_name = share
        .as_ref()
        .map(|s| fp_auth::share_unlock::cookie_name(&s.key));
    let now = fp_up2k::now();
    let _permit = hash_permit(url_pw.as_deref(), headers).await;
    let (s2, h2, sh2) = (snap.clone(), headers.clone(), share.clone());
    let res = tokio::task::spawn_blocking(move || {
        let header = |k: &str| h2.get(k).and_then(|v| v.to_str().ok());
        let unlock = unlock_name.as_deref().and_then(|n| cookie_value(&h2, n));
        let v = fp_auth::Visit {
            peer: peer.ip(),
            url_pw: url_pw.as_deref(),
            header: &header,
            lock: sh2.as_ref().and_then(|s| {
                Some(fp_auth::ShareLock {
                    key: &s.key,
                    pw_hash: s.pw.as_deref()?,
                })
            }),
            unlock_cookie: unlock.as_deref(),
            now,
        };
        s2.auth.authenticate_visitor(&v)
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?;
    let v = res.map_err(ApiError::from)?;
    let unlock_cookie = share.as_ref().and_then(|s| {
        let prefix = snap.vfs.share_prefix()?;
        let ttl = snap.config.global.share_rules.unlock_ttl;
        unlock_cookie_header(s, prefix, &v.cookie, now, ttl, https)
    });
    Ok(Who {
        id: v.identity(),
        via: Via::Anonymous,
        cookie: CookieOut::Keep,
        unlock_cookie,
        client_ip: v.client_ip,
        ip_source: v.ip_source,
    })
}

/// `Set-Cookie` for a share's unlock cookie (fp-auth share_unlock.rs): scoped to the share's
/// own path, so it reaches no other share; `HttpOnly` (the app never reads it); `SameSite=Lax`
/// (sent on same-site requests and when a visitor opens a share link from mail or chat, never
/// on cross-site subrequests); `Secure` over TLS; it lasts the unlock TTL, at most until the
/// share expires.
fn unlock_cookie_header(
    s: &fp_vfs::Share,
    prefix: &VPath,
    act: &fp_auth::UnlockCookie,
    now: i64,
    ttl: std::time::Duration,
    https: bool,
) -> Option<HeaderValue> {
    use fp_auth::UnlockCookie;
    let name = fp_auth::share_unlock::cookie_name(&s.key);
    let path = format!(
        "/{}/{}/",
        crate::listing::quotep(prefix.as_str()),
        s.key.as_str()
    );
    let secure = if https { "; Secure" } else { "" };
    let (value, max_age) = match act {
        UnlockCookie::Keep => return None,
        UnlockCookie::Clear => ("x".to_owned(), 0),
        UnlockCookie::Issue(v) => {
            let ttl = ttl.as_secs() as i64;
            let left = s.expires.map_or(ttl, |e| (e - now).clamp(1, ttl));
            (v.clone(), left)
        }
    };
    HeaderValue::from_str(&format!(
        "{name}={value}; Path={path}; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}"
    ))
    .ok()
}

impl CookieOut {
    /// A session just started.
    pub fn issued(i: &fp_auth::Issued) -> CookieOut {
        CookieOut::Set {
            token: i.token.expose().to_owned(),
            max_age: i.max_age,
        }
    }
}

pub struct Ctx {
    pub snap: Arc<Snapshot>,
    pub vpath: VPath,
    /// The request path ended in `/` (a folder URL).
    pub trailing_slash: bool,
    pub query: Query,
    pub headers: HeaderMap,
    /// In [`Realm::Share`] always anonymous (no user, groups or token scope), at most with the
    /// visited share unlocked.
    pub id: Identity,
    pub via: Via,
    pub realm: Realm,
    /// Answer errors as JSON.
    pub api: bool,
    pub cookie: CookieOut,
    /// `Set-Cookie` for the visited share's unlock cookie (share realm only).
    pub unlock_cookie: Option<HeaderValue>,
    cookie_name: &'static str,
    /// The real client (right-most untrusted hop), for logs and bans.
    pub client_ip: std::net::IpAddr,
    /// How `client_ip` was found; see [`Ctx::ip_is_ambiguous`].
    pub ip_source: fp_auth::client_ip::IpSource,
}

impl Ctx {
    /// Decode, authenticate (on the blocking pool: argon2), and decide JSON vs text.
    pub async fn build(
        snap: Arc<Snapshot>,
        req: &Parts,
        peer: SocketAddr,
    ) -> Result<Ctx, (ApiError, bool)> {
        let headers = req.headers.clone();
        let raw_path = req.uri.path();
        let query = Query::parse(req.uri.query()).map_err(|e| (e, false))?;
        let api = wants_json(&headers, &query);
        let err = |e| (e, api);

        let decoded = percent_decode_str(raw_path)
            .decode_utf8()
            .map_err(|_| err(ApiError::BadRequest("path is not UTF-8")))?;
        let vpath =
            VPath::parse(&decoded).map_err(|_| err(ApiError::BadRequest("invalid path")))?;
        let trailing_slash = raw_path.ends_with('/');
        check_cookies(&headers).map_err(err)?;

        // Behind nginx, TLS ends at the proxy; it says so in X-Forwarded-Proto.
        let https = headers
            .get("x-forwarded-proto")
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"https"));
        let cookie_name = if https { "cppws" } else { "cppwd" };

        let url_pw = query.get(fp_auth::PW_PARAM).map(str::to_owned);
        let realm = match snap.vfs.share_part(&vpath) {
            Some((key, _)) => Realm::Share {
                key: key.to_owned(),
            },
            None => Realm::Main,
        };
        let who = match &realm {
            Realm::Main => who_main(&snap, &headers, peer, url_pw, cookie_name).await,
            Realm::Share { key } => who_visitor(&snap, &headers, peer, url_pw, key, https).await,
        }
        .map_err(err)?;

        Ok(Ctx {
            snap,
            vpath,
            trailing_slash,
            query,
            headers,
            id: who.id,
            via: who.via,
            realm,
            api,
            cookie: who.cookie,
            unlock_cookie: who.unlock_cookie,
            cookie_name,
            client_ip: who.client_ip,
            ip_source: who.ip_source,
        })
    }

    /// Under the share prefix (a share visitor; see [`Realm`]).
    pub fn in_share(&self) -> bool {
        matches!(self.realm, Realm::Share { .. })
    }

    /// Whether a move/copy destination is inside the share this visitor is in. Outside it their
    /// identity is anonymous, and an anonymous write rule (a public drop folder) must not let a
    /// share visitor publish the share's contents there (or move them out).
    pub(crate) fn in_share_scope(&self, vp: &VPath) -> bool {
        match &self.realm {
            Realm::Main => true,
            Realm::Share { key } => self
                .snap
                .vfs
                .share_part(vp)
                .is_some_and(|(k, _)| k == key.as_str()),
        }
    }

    /// The client-IP header came from a peer not in `xff-src`, so `client_ip` may be shared by
    /// every client behind a misconfigured proxy (upstream's `bad_xff`). IP-matched features
    /// (unpost, `?ups`) must not run on it.
    pub fn ip_is_ambiguous(&self) -> bool {
        self.ip_source == fp_auth::client_ip::IpSource::UntrustedForward
    }

    /// The client IP as recorded with uploads, for matching "my uploads"; `None` when it cannot
    /// tell clients apart ([`Ctx::ip_is_ambiguous`]), so callers fall back to the account alone.
    pub fn ip_for_matching(&self) -> Option<String> {
        (!self.ip_is_ambiguous()).then(|| self.client_ip.to_string())
    }

    /// The original query (`?…`), for redirects. Rebuilt from the parsed pairs, minus `pw`.
    /// The query for the access log, secrets left out.
    pub fn query_suffix(&self) -> String {
        self.query.loggable()
    }

    pub fn signed_in(&self) -> bool {
        self.id.user.is_some()
    }

    /// Admin of at least one volume (upstream's `avol`): the control panel's admin parts, the
    /// metrics, `dl-list` and `dont-ban` use it.
    pub fn is_admin_somewhere(&self) -> bool {
        self.snap
            .vfs
            .volumes()
            .any(|v| v.perms(&self.id).contains(fp_config::Perms::ADMIN))
    }

    /// Account name as upstream reports it (`*` = anonymous).
    pub fn acct(&self) -> &str {
        self.id.user.as_ref().map_or("*", |u| u.as_str())
    }

    pub fn resolve(&self, need: Perms) -> Result<fp_vfs::Resolved, ApiError> {
        self.snap
            .vfs
            .resolve(&self.vpath, &self.id, need)
            .map_err(|e| ApiError::from_vfs(e, self.signed_in()))
    }

    /// Add the `Set-Cookie` this request's authentication decided on — unless the handler set
    /// the session cookie itself (sign-in, chpw, logout): its decision is newer. Sending both
    /// made a sign-in from a browser with a stale cookie (every browser, after a restart) set
    /// the new session and clear it again in the same response, so the user stayed signed out.
    pub fn apply_cookie(&self, resp: &mut axum::response::Response) {
        let prefix = format!("{}=", self.cookie_name);
        let handled = resp
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .any(|v| v.as_bytes().starts_with(prefix.as_bytes()));
        if !handled && let Some(c) = self.cookie_header(&self.cookie) {
            resp.headers_mut().append(header::SET_COOKIE, c);
        }
    }

    /// `Set-Cookie` for the session cookie this request uses (`cppws` over TLS, else `cppwd`).
    pub(crate) fn cookie_header(&self, out: &CookieOut) -> Option<HeaderValue> {
        let secure = if self.cookie_name == "cppws" {
            "; Secure"
        } else {
            ""
        };
        let v = match out {
            CookieOut::Keep => return None,
            // Max-Age: without it the browser drops the cookie when it closes, and the user is
            // signed out although the server still holds the session
            CookieOut::Set { token, max_age } => format!(
                "{}={token}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax{secure}",
                self.cookie_name,
                max_age.as_secs()
            ),
            CookieOut::Clear => format!(
                "{}=x; Path=/; Max-Age=0; HttpOnly; SameSite=Lax{secure}",
                self.cookie_name
            ),
        };
        HeaderValue::from_str(&v).ok()
    }

    /// The session cookie the client sent, if any.
    pub(crate) fn session_cookie(&self) -> Option<String> {
        cookie_value(&self.headers, self.cookie_name)
    }
}

fn wants_json(h: &HeaderMap, q: &Query) -> bool {
    q.has("j")
        || q.has("ls")
        || q.has("tree")
        || h.get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|a| a.contains("application/json"))
}

/// Upstream's `cookie-cmax` / `cookie-nmax` (8192 characters, 50 cookies): every request
/// splits the Cookie header, so a huge one costs on every request.
const COOKIE_MAX_LEN: usize = 8192;
const COOKIE_MAX_COUNT: usize = 50;

fn check_cookies(h: &HeaderMap) -> Result<(), ApiError> {
    let (mut len, mut n) = (0, 0);
    for v in h.get_all(header::COOKIE) {
        len += v.len();
        n += v
            .as_bytes()
            .split(|b| *b == b';')
            .filter(|kv| kv.contains(&b'='))
            .count();
    }
    if len > COOKIE_MAX_LEN {
        return Err(ApiError::BadRequest("cookie header too big"));
    }
    if n > COOKIE_MAX_COUNT {
        return Err(ApiError::BadRequest("too many cookies"));
    }
    Ok(())
}

pub(crate) fn cookie_value(h: &HeaderMap, name: &str) -> Option<String> {
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|kv| {
            let (k, v) = kv.trim().split_once('=')?;
            (k == name).then(|| v.to_owned())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_caps_as_upstream() {
        let h = |v: String| {
            let mut m = HeaderMap::new();
            m.insert(header::COOKIE, v.parse().unwrap());
            m
        };
        assert!(check_cookies(&h("a=1; b=2".into())).is_ok());
        assert!(check_cookies(&h("x=".to_owned() + &"y".repeat(8200))).is_err());
        let many: Vec<String> = (0..51).map(|i| format!("c{i}=1")).collect();
        assert!(check_cookies(&h(many.join("; "))).is_err());
        assert!(check_cookies(&h(many[..50].join("; "))).is_ok());
    }

    #[test]
    fn query_flags_and_values() {
        let q = Query::parse(Some("ls&dots&pw=a%2Bb+c&TH=w")).unwrap();
        assert!(q.has("ls") && q.has("dots"));
        assert_eq!(q.get("pw"), Some("a+b+c"));
        assert_eq!(q.get("th"), Some("w"));
        assert!(Query::parse(Some("a=%0a")).is_err());
        assert!(Query::parse(Some(&"a&".repeat(13))).is_err());
    }

    #[test]
    fn secrets_stay_out_of_the_log() {
        let q = Query::parse(Some("access_token=SECRET1&pw=SECRET2&ls&th=w")).unwrap();
        let l = q.loggable();
        assert_eq!(l, "?ls&th=w");
        assert_eq!(Query::parse(Some("pw=x")).unwrap().loggable(), "");
    }

    /// Property (audit §2 parser fuzz pass): the query string answers every input, and what it
    /// accepts is within upstream's parameter cap, lower-cased keys, no control characters.
    mod query_props {
        use proptest::prelude::*;

        use super::*;

        proptest! {
            #[test]
            fn query_strings_answer(raw in prop_oneof![
                any::<String>(),
                "[a-zA-Z=&%0-9+]{0,40}",
                prop::collection::vec("[a-z]{1,3}(=[a-z%0-9A-F]{0,6})?", 0..16).prop_map(|p| p.join("&")),
            ]) {
                if let Ok(q) = Query::parse(Some(&raw)) {
                    prop_assert!(q.0.len() <= MAX_PARAMS);
                    for (k, v) in &q.0 {
                        prop_assert_eq!(k, &k.to_ascii_lowercase());
                        prop_assert!(!k.chars().chain(v.chars()).any(char::is_control));
                    }
                    let _ = q.loggable();
                }
            }
        }
    }
}
