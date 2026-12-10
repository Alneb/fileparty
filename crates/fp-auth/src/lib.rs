//! fp-auth: who is making a request.
//!
//! HTTP-agnostic: the server hands over what the client presented ([`Presented`]) and gets an
//! [`Identity`] (user + groups) for fp-vfs, the real client IP, and how it was established.
//! Long-lived state (sessions, bans) lives in [`AuthState`] and survives config reloads; the
//! [`Authenticator`] itself is part of the immutable config snapshot.
//!
//! Wire compatibility kept: `?pw=`, the `PW:` header, Basic auth (`pw`, `user:pw`, `pw:x`), the
//! `cppwd`/`cppws` cookies, `bauth-last`, IdP headers from `xff-src` peers. What changed and why
//! is in docs/SECURITY.md (cookie = session token, per-hash salts, right-to-left XFF, explicit
//! wrong password = error, constant-time compares).

pub mod bans;
pub mod chpw;
pub mod client_ip;
mod db;
pub mod idp_users;
pub mod password;
pub mod sessions;
pub mod share_guard;
pub mod share_unlock;
pub mod tokens;

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use fp_config::global::{Idp, TrustedProxies};
use fp_config::{Config, GroupName, UserName};
pub use fp_vfs::Identity;

use crate::bans::Bans;
use crate::password::Accounts;
pub use crate::sessions::{Issued, Lifetime, SessionToken, Sessions};

/// Upstream's header/param names (`--pw-hdr`, `--pw-urlp`); clients hardcode them.
pub const PW_HEADER: &str = "pw";
pub const PW_PARAM: &str = "pw";
/// Upstream's "logged out" cookie value; `?pw=x` is upstream's "log out" link (the stock UI's,
/// and the old `ui/`'s logout): it ends this browser's session and is never a wrong password.
const COOKIE_LOGGED_OUT: &str = "x";
/// fileparty's own: a share password, percent-encoded UTF-8 (how the web app unlocks a share).
pub const SHARE_PW_HEADER: &str = "x-fp-pw";

/// What the client presented. Header names are lowercase; `header` looks one up.
pub struct Presented<'a> {
    pub peer: IpAddr,
    /// `?pw=` (already percent-decoded).
    pub url_pw: Option<&'a str>,
    /// The `cppwd` (plain HTTP) or `cppws` (TLS) cookie, as the server chose.
    pub cookie: Option<&'a str>,
    pub header: &'a dyn Fn(&str) -> Option<&'a str>,
}

/// What a **share visitor** presented (a request under the share prefix): only what can carry
/// the share's password, its unlock cookie, and the headers for the client IP. The session
/// cookie is never handed over, and [`Authenticator::authenticate_visitor`] reads no IdP
/// header, token or account password, so no account identity can reach a share request
/// (docs/SECURITY.md §51).
pub struct Visit<'a> {
    pub peer: IpAddr,
    /// `?pw=` (already percent-decoded).
    pub url_pw: Option<&'a str>,
    /// Header lookup (lowercase names): the client-IP header, `PW:`, `x-fp-pw` and
    /// `Authorization: Basic`.
    pub header: &'a dyn Fn(&str) -> Option<&'a str>,
    /// The visited share, when it has a password. `None` (a public share, an unknown key, the
    /// prefix itself): every presented secret is ignored.
    pub lock: Option<ShareLock<'a>>,
    /// The value of this share's unlock cookie (share_unlock.rs), if the browser sent one.
    pub unlock_cookie: Option<&'a str>,
    /// Unix seconds.
    pub now: i64,
}

/// What the HTTP layer should do with the visited share's unlock cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnlockCookie {
    /// Nothing to change (none sent and none earned, or a valid one sent).
    Keep,
    /// The password was just given: remember it with this value.
    Issue(String),
    /// The cookie sent no longer matches (password changed, too old, forged): delete it.
    Clear,
}

/// A share visitor: anonymous, plus the share it unlocked. Turned into an [`Identity`] only by
/// [`Visitor::identity`], which never has a user, groups or a token scope.
#[derive(Debug)]
pub struct Visitor {
    pub client_ip: IpAddr,
    pub ip_source: client_ip::IpSource,
    /// The share whose password this request gave, by cookie or in the request.
    pub unlocked: Option<fp_vfs::ShareKey>,
    pub cookie: UnlockCookie,
}

impl Visitor {
    pub fn identity(&self) -> Identity {
        Identity {
            share: self.unlocked.clone(),
            ..Identity::ANONYMOUS
        }
    }
}

/// A share's key and its stored password hash (ours, or upstream's `+…`).
#[derive(Clone, Copy)]
pub struct ShareLock<'a> {
    pub key: &'a fp_vfs::ShareKey,
    pub pw_hash: &'a str,
}

/// How the identity was established.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Anonymous,
    /// A password in `?pw=`, `PW:` or Basic. The HTTP layer may turn
    /// this into a session cookie for browser navigations and the login form.
    Password,
    Session,
    Idp,
    /// An API token (tokens.rs): its owner, narrowed by its scope. Never turned into a session
    /// cookie, and may not manage tokens.
    Token,
}

#[derive(Debug)]
pub struct Authenticated {
    pub identity: Identity,
    pub client_ip: IpAddr,
    /// How `client_ip` was derived; [`client_ip::IpSource::UntrustedForward`] turns off the
    /// features that identify clients by IP.
    pub ip_source: client_ip::IpSource,
    pub via: Via,
    /// What the HTTP layer should do with the session cookie the client sent.
    pub cookie: CookieAction,
}

/// What to do with the session cookie a request carried. One value, so "clear it" and "refresh
/// it" can never both be asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieAction {
    Keep,
    /// Stale, invalid, or logged out (`?pw=x`): clear it.
    Clear,
    /// Its session slid: send the same cookie again with this `Max-Age`.
    Refresh(Duration),
}

impl Via {
    /// The name `?h&j` reports (`auth.via`), so the app knows e.g. that signing out of an IdP
    /// identity means the IdP's portal.
    pub fn as_str(self) -> &'static str {
        match self {
            Via::Anonymous => "anonymous",
            Via::Password => "password",
            Via::Session => "session",
            Via::Idp => "idp",
            Via::Token => "token",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    /// An explicitly presented password (not a stale cookie) matched no account, and no trusted
    /// IdP identity is present. upstream silently continued as anonymous (HTTP 200 on a wrong
    /// `?pw=`), so clients could not tell a typo from an empty folder.
    #[error("wrong password")]
    WrongPassword { client_ip: IpAddr },
    #[error("banned for {}s", .remaining.as_secs())]
    Banned {
        client_ip: IpAddr,
        remaining: Duration,
    },
    /// Too many wrong share passwords from this client or on this share (`shr-pw-ip`,
    /// `shr-pw-key`): not checked at all until `retry_after` has passed.
    #[error("too many wrong share passwords; retry in {}s", .retry_after.as_secs())]
    ShareThrottled {
        client_ip: IpAddr,
        retry_after: Duration,
    },
}

/// State that outlives a config snapshot.
pub struct AuthState {
    pub sessions: Sessions,
    pub bans: Bans,
    /// API tokens, in `<hist>/fileparty-tokens.db` (none without a global `hist`).
    pub tokens: tokens::TokenStore,
    /// Wrong share passwords per IP and per share (share_guard.rs).
    pub share_guard: share_guard::ShareGuard,
    /// Signs the share unlock cookies (share_unlock.rs); kept in `<hist>` across restarts.
    pub unlock_key: share_unlock::UnlockKey,
    /// How long an unlock cookie is good for (`shr-unlock`).
    pub unlock_ttl: std::time::Duration,
}

/// Login sessions in `<hist>/fileparty-sessions.db`; memory-only (logged) without `hist` or when the
/// file cannot be opened — signing in still works, it just does not survive a restart.
fn open_sessions(cfg: &Config) -> Sessions {
    let Some(path) = cfg
        .global
        .hist
        .as_ref()
        .map(|h| h.join(sessions::SESSIONS_DB_NAME))
    else {
        tracing::warn!(
            "login sessions are kept in memory only (set the global `hist`): a restart signs everyone out"
        );
        return Sessions::in_memory();
    };
    match Sessions::open(&path) {
        Ok(s) => {
            tracing::info!(db = %path.display(), sessions = s.len(), "login sessions loaded");
            s
        }
        Err(e) => {
            tracing::error!(
                "login sessions in memory only: cannot open {}: {e}",
                path.display()
            );
            Sessions::in_memory()
        }
    }
}

impl AuthState {
    pub fn new(cfg: &Config) -> Arc<AuthState> {
        let db = cfg
            .global
            .hist
            .as_ref()
            .map(|h| h.join(tokens::TOKENS_DB_NAME));
        let tokens = tokens::TokenStore::open(db.as_deref()).unwrap_or_else(|e| {
            tracing::error!(
                "API tokens off: cannot open {}: {e}",
                db.as_deref().map_or("".into(), |p| p.display().to_string())
            );
            tokens::TokenStore::open(None).expect("no database")
        });
        Arc::new(AuthState {
            sessions: open_sessions(cfg),
            bans: Bans::with_strikes(cfg.global.ban_pw, cfg.global.strikes.clone()),
            tokens,
            share_guard: share_guard::ShareGuard::new(&cfg.global.share_rules),
            unlock_key: share_unlock::UnlockKey::load(cfg.global.hist.as_deref()),
            unlock_ttl: cfg.global.share_rules.unlock_ttl,
        })
    }
}

pub struct Authenticator {
    accounts: Accounts,
    /// The accounts as configured (`chpw` fingerprints the configured password).
    config_accounts: Vec<fp_config::Account>,
    chpw: Option<chpw::Policy>,
    groups: BTreeMap<GroupName, BTreeSet<UserName>>,
    trusted: TrustedProxies,
    client_ip_header: String,
    idp: Idp,
    /// `idp-users`: confirms a token's owner and supplies their IdP groups at use.
    idp_users: Option<Arc<idp_users::IdpUsers>>,
    basic_auth: bool,
    basic_auth_last: bool,
    state: Arc<AuthState>,
    /// `[tokens]` from the config: SHA-256 of the text, and what it stands for.
    declared: Vec<([u8; 32], fp_config::DeclaredToken)>,
    /// `logout` / `logout-max` of this snapshot.
    lifetime: Lifetime,
    /// Each account's credential stamp as configured (before any `chpw` override), computed
    /// once per snapshot: it costs an argon2 run for a plain-text password.
    base_stamps: BTreeMap<UserName, [u8; 32]>,
}

/// The configured credential of `a`, keyed with the persisted stamp `key` (see
/// [`sessions::CredStamp`]). Plain-text passwords go through [`password::slow_fingerprint`]
/// first: the stamp is stored next to its key, and must not be a fast hash of a password.
/// Hashed secrets (`$argon2id$…`, upstream's `+…`) are slow hashes already.
fn base_stamp(key: &[u8; 32], a: &fp_config::Account) -> [u8; 32] {
    use hmac::{Hmac, Mac};
    let mac = |parts: &[&[u8]]| -> [u8; 32] {
        let mut m = <Hmac<sha2::Sha256> as Mac>::new_from_slice(key).expect("any key length");
        for p in parts {
            m.update(&(p.len() as u64).to_le_bytes());
            m.update(p);
        }
        m.finalize().into_bytes().into()
    };
    let user = a.name.as_str().as_bytes();
    let (kind, material): (&[u8], Vec<u8>) = match &a.secret {
        fp_config::Secret::Plain(pw) => {
            let s = mac(&[b"fp-stamp-salt", user]);
            let salt: [u8; 16] = s[..16].try_into().expect("16 of 32 bytes");
            (b"plain", password::slow_fingerprint(pw, &salt).to_vec())
        }
        fp_config::Secret::Phc(s) => (b"phc", s.as_bytes().to_vec()),
        fp_config::Secret::Legacy(s) => (b"legacy", s.as_bytes().to_vec()),
        // read into Plain at startup (`resolve_secrets`); the path is stable if not
        fp_config::Secret::File(p) => (b"file", p.as_os_str().as_encoded_bytes().to_vec()),
    };
    mac(&[b"fp-session-stamp", kind, &material, user])
}

impl Authenticator {
    pub fn new(cfg: &Config, state: Arc<AuthState>) -> Result<Authenticator, password::SetupError> {
        let g = &cfg.global;
        let accounts = Accounts::new(&cfg.accounts, g.legacy_hash, g.legacy_salt.as_deref())?;
        let chpw = if g.chpw.on {
            let db = g
                .chpw
                .db
                .clone()
                .or_else(|| g.hist.as_ref().map(|h| h.join("fileparty-chpw.json")))
                .ok_or(password::SetupError::ChpwNoStore)?;
            let p = chpw::Policy {
                db,
                min_len: g.chpw.min_len,
                deny: g.chpw.deny.iter().cloned().collect(),
            };
            chpw::apply(&p, &cfg.accounts, &accounts);
            Some(p)
        } else {
            None
        };
        let key = state.sessions.stamp_key();
        let base_stamps = cfg
            .accounts
            .iter()
            .map(|a| (a.name.clone(), base_stamp(key, a)))
            .collect();
        Ok(Authenticator {
            lifetime: Lifetime::from_config(g),
            base_stamps,
            accounts,
            config_accounts: cfg.accounts.clone(),
            chpw,
            groups: cfg.groups.clone(),
            trusted: g.trusted_proxies.clone(),
            client_ip_header: g.client_ip_header.clone(),
            idp: g.idp.clone(),
            idp_users: g
                .idp
                .users_file
                .clone()
                .map(|p| Arc::new(idp_users::IdpUsers::new(p))),
            basic_auth: g.basic_auth,
            basic_auth_last: g.basic_auth_last,
            state,
            declared: cfg
                .tokens
                .iter()
                .filter_map(|t| {
                    use sha2::{Digest, Sha256};
                    let text = t.text.as_deref()?;
                    Some((Sha256::digest(text.as_bytes()).into(), t.clone()))
                })
                .collect(),
        })
    }

    /// A `[tokens]` token from the config, compared in constant time against each.
    fn declared_token(&self, text: &str) -> Option<tokens::TokenUser> {
        use sha2::{Digest, Sha256};
        use subtle::ConstantTimeEq;
        let h: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        let (_, t) = self
            .declared
            .iter()
            .find(|(d, _)| bool::from(d.ct_eq(&h)))?;
        Some(tokens::TokenUser {
            id: format!("config:{}", t.name),
            owner: t.owner.clone(),
            groups: Default::default(),
            scope: fp_vfs::Scope {
                perms: t.perms,
                paths: t.paths.clone(),
            },
        })
    }

    /// The config's `[tokens]` as listed (of `owner`, or all), never with their text.
    pub fn declared_tokens(&self, owner: Option<&UserName>) -> Vec<tokens::TokenInfo> {
        self.declared
            .iter()
            .map(|(_, t)| t)
            .filter(|t| owner.is_none_or(|o| &t.owner == o))
            .map(|t| tokens::TokenInfo {
                id: format!("config:{}", t.name),
                owner: t.owner.clone(),
                name: t.name.clone(),
                perms: t.perms.letters(),
                paths: t.paths.iter().map(|p| format!("/{}", p.as_str())).collect(),
                created: 0,
                expires: None,
                last_used: None,
                from_config: true,
            })
            .collect()
    }

    pub fn state(&self) -> &Arc<AuthState> {
        &self.state
    }

    /// Establish the identity. **Blocking** (argon2 on cache misses): call via `spawn_blocking`.
    pub fn authenticate(&self, p: &Presented<'_>) -> Result<Authenticated, AuthError> {
        let cip = self.client(p.peer, p.header)?;
        let client_ip = cip.ip;
        let ok = |user: Option<UserName>, via, cookie| Authenticated {
            identity: self.identity(user, None),
            client_ip,
            ip_source: cip.source,
            via,
            cookie,
        };

        let cookie = p
            .cookie
            .filter(|c| !c.is_empty() && *c != COOKIE_LOGGED_OUT);
        let basic = (self.basic_auth && !(self.basic_auth_last && cookie.is_some()))
            .then(|| (p.header)("authorization").and_then(decode_basic))
            .flatten();
        // Share requests never come here (authenticate_visitor), so nothing below unlocks a
        // share: an identity from this function always has `share: None`.
        let explicit = explicit_pw(p.url_pw, p.header);

        // 0b. `?pw=x`: upstream's "log out" link. This browser's session ends; not a wrong
        //     password (each logout used to count towards a ban: four logouts and `ban-pw: 4`
        //     locked the user out).
        if explicit.is_some() && p.url_pw == Some(COOKIE_LOGGED_OUT) {
            if let Some(c) = cookie {
                self.state.sessions.revoke(c);
            }
            // the IdP still vouches (only its own portal can sign that out)
            if let Some(mut a) = self.idp_identity(p, cip) {
                a.cookie = CookieAction::Clear;
                return Ok(a);
            }
            return Ok(ok(None, Via::Anonymous, CookieAction::Clear));
        }

        // 1. One credential per request when a token is involved: if any channel carries a
        //    token, every channel that carries anything must carry THAT token. nginx's gate
        //    checks one channel and the request then reaches this code; without this rule a
        //    valid token in `PW:` plus `?pw=admin:<guess>` (or a stolen session) was a
        //    single-factor login past Authelia (security review 2026-12-09, finding 4).
        {
            let auth = (p.header)("authorization");
            let bearer = auth
                .and_then(|h| h.trim().split_once(' '))
                .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
                .map(|(_, t)| t.trim().to_owned());
            let basic_pw = auth
                .and_then(decode_basic)
                .and_then(|b| b.split_once(':').map(|(_, pw)| pw.to_owned()));
            let creds: Vec<String> = [
                bearer,
                basic_pw,
                p.url_pw.filter(|s| !s.is_empty()).map(str::to_owned),
                (p.header)(PW_HEADER)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            ]
            .into_iter()
            .flatten()
            .collect();
            if let Some(tok) = creds.iter().find(|c| c.starts_with(tokens::PREFIX))
                && creds.iter().any(|c| c != tok)
            {
                return Err(self.refuse(client_ip));
            }
        }

        // 1a. An API token (`Authorization: Bearer fpt_…`, or as a password: `?pw=`, `PW:`,
        //     Basic `token:fpt_…`) decides alone: valid → its owner, narrowed; invalid → refused
        //     (and counted towards a ban), even when an IdP header is present.
        let bearer = (p.header)("authorization")
            .and_then(|h| h.trim().split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, t)| t.trim().to_owned());
        let token_text = bearer
            .or_else(|| {
                explicit
                    .filter(|t| t.starts_with(tokens::PREFIX))
                    .map(str::to_owned)
            })
            .or_else(|| {
                basic
                    .as_deref()
                    .and_then(|b| b.split_once(':'))
                    .map(|(_, pw)| pw)
                    .filter(|pw| pw.starts_with(tokens::PREFIX))
                    .map(str::to_owned)
            });
        if let Some(t) = token_text {
            let Some(tu) = self
                .declared_token(&t)
                .or_else(|| self.state.tokens.verify(&t))
            else {
                return Err(self.refuse(client_ip));
            };
            // Config groups are looked up live (TOKENS.md): drop the copies frozen into the
            // token at creation, or removing the owner from a `[groups]` entry would not
            // revoke its tokens. IdP groups stay: a token request has no `Remote-Groups`.
            let mut groups: std::collections::BTreeSet<fp_config::GroupName> = tu
                .groups
                .iter()
                .filter(|g| !self.groups.contains_key(*g))
                .cloned()
                .collect();
            // With the IdP's user list: the owner must still be there (and enabled), and the
            // IdP groups are theirs NOW, not the ones frozen at creation.
            if let Some(list) = &self.idp_users {
                match list.current(tu.owner.as_str()) {
                    Ok(u) => {
                        groups = u
                            .groups
                            .iter()
                            .filter_map(|g| GroupName::new(g).ok())
                            .filter(|g| !self.groups.contains_key(g))
                            .collect();
                    }
                    Err(why) => {
                        tracing::warn!(owner = %tu.owner.as_str(), ?why, "token refused: owner not confirmed by idp-users");
                        return Err(self.refuse(client_ip));
                    }
                }
            }
            // A token cannot outlive its owner's account, unless an IdP header makes any name
            // an account (the same rule as `Vfs::stored_identity`).
            if self.idp.user_headers.is_empty()
                && !self.config_accounts.iter().any(|a| a.name == tu.owner)
            {
                return Err(self.refuse(client_ip));
            }
            let mut identity = self.identity(Some(tu.owner), Some(groups));
            identity.scope = Some(Arc::new(tu.scope));
            return Ok(Authenticated {
                identity,
                client_ip,
                ip_source: cip.source,
                via: Via::Token,
                cookie: CookieAction::Keep,
            });
        }

        // 1. An explicit credential decides; a wrong one is an error unless the IdP vouches.
        let explicit_user = match (explicit, &basic) {
            (Some(pw), _) => Some(self.by_secret(pw)),
            (None, Some(b)) => Some(self.by_basic(b)),
            (None, None) => None,
        };
        match explicit_user {
            Some(Some((user, via))) => return Ok(ok(Some(user), via, CookieAction::Keep)),
            Some(None) => {
                if let Some(a) = self.idp_identity(p, cip) {
                    return Ok(a);
                }
                return Err(self.refuse(client_ip));
            }
            None => {}
        }

        // 2. The cookie holds a session token and nothing else. Upstream's password cookies are
        //    not tried as passwords: that would be an unbanned guessing channel (or, banned, a
        //    stale cookie on a page with many parallel requests would ban its own user). After
        //    the switch such browsers sign in once more.
        let mut cookie_action = CookieAction::Keep;
        if let Some(c) = cookie {
            match self.session_user(c) {
                Some(live) => {
                    let action = live
                        .refresh
                        .map_or(CookieAction::Keep, CookieAction::Refresh);
                    return Ok(ok(Some(live.user), Via::Session, action));
                }
                None => cookie_action = CookieAction::Clear,
            }
        }

        // 3. IdP headers from a trusted proxy.
        if let Some(mut a) = self.idp_identity(p, cip) {
            a.cookie = cookie_action;
            return Ok(a);
        }
        Ok(ok(None, Via::Anonymous, cookie_action))
    }

    /// The client IP (warning about a misconfigured proxy), refused while it is banned. The
    /// first step of both [`Self::authenticate`] and [`Self::authenticate_visitor`].
    fn client<'a>(
        &self,
        peer: IpAddr,
        header: &'a dyn Fn(&str) -> Option<&'a str>,
    ) -> Result<client_ip::ClientIp, AuthError> {
        let cip = client_ip::resolve(peer, header(&self.client_ip_header), &self.trusted);
        if cip.is_ambiguous() {
            // upstream logs this on every such request too: it is a config error worth noticing.
            tracing::warn!(
                peer = %peer,
                header = self.client_ip_header,
                "got a client-IP header from an untrusted source; if this is your reverse proxy, add it to `xff-src`. Until then unpost and the upload list are disabled for these requests, since every client behind it shares one IP"
            );
        }
        if let Some(remaining) = self.state.bans.banned(cip.ip) {
            return Err(AuthError::Banned {
                client_ip: cip.ip,
                remaining,
            });
        }
        Ok(cip)
    }

    /// A request under the share prefix: anonymous, whatever else it carries (session cookie,
    /// IdP headers, API token, account password), plus the visited share when its password is
    /// given (`x-fp-pw` percent-encoded, `?pw=`, `PW:`, or Basic as `pw`, `x:pw` or `pw:x`).
    /// A wrong one is refused and counted twice: towards `ban-pw` and towards the share limits
    /// (share_guard.rs), which once full answer [`AuthError::ShareThrottled`] before any hash
    /// is computed.
    ///
    /// A valid unlock cookie for this share (share_unlock.rs) unlocks it without a password
    /// and without touching the limits; a password that unlocks earns a fresh cookie; a cookie
    /// that no longer matches is cleared.
    /// **Blocking** (argon2): call via `spawn_blocking`.
    pub fn authenticate_visitor(&self, v: &Visit<'_>) -> Result<Visitor, AuthError> {
        let cip = self.client(v.peer, v.header)?;
        let visitor = |unlocked, cookie| Visitor {
            client_ip: cip.ip,
            ip_source: cip.source,
            unlocked,
            cookie,
        };
        let Some(lock) = v.lock else {
            return Ok(visitor(None, UnlockCookie::Keep));
        };
        let unlock_key = &self.state.unlock_key;
        let mut stale = UnlockCookie::Keep;
        if let Some(c) = v.unlock_cookie {
            if unlock_key.verify(lock.key, lock.pw_hash, c, v.now, self.state.unlock_ttl) {
                return Ok(visitor(Some(lock.key.clone()), UnlockCookie::Keep));
            }
            stale = UnlockCookie::Clear;
        }
        let explicit = explicit_pw(v.url_pw, v.header);
        let basic = self
            .basic_auth
            .then(|| (v.header)("authorization").and_then(decode_basic))
            .flatten();
        // the app's way: `x-fp-pw`, percent-encoded UTF-8 (a browser cannot put just any
        // character into a header, and a URL would leave the password in logs and history)
        let encoded = (v.header)(SHARE_PW_HEADER).and_then(|h| {
            percent_encoding::percent_decode_str(h)
                .decode_utf8()
                .ok()
                .map(|s| s.into_owned())
        });
        let mut candidates: Vec<&str> = encoded.as_deref().into_iter().collect();
        candidates.extend(explicit);
        if let Some(b) = basic.as_deref() {
            candidates.push(b);
            if let Some((u, pw)) = b.split_once(':') {
                candidates.extend([pw, u]);
            }
        }
        if candidates.is_empty() {
            return Ok(visitor(None, stale)); // the VFS answers "share password required"
        }
        let now = std::time::Instant::now();
        let guard = &self.state.share_guard;
        if let Err(t) = guard.check(cip.ip, lock.key, now) {
            return Err(AuthError::ShareThrottled {
                client_ip: cip.ip,
                retry_after: t.retry_after,
            });
        }
        if candidates
            .into_iter()
            .any(|c| self.accounts.verify_share(lock.pw_hash, c))
        {
            let fresh = unlock_key.issue(lock.key, lock.pw_hash, v.now);
            return Ok(visitor(Some(lock.key.clone()), UnlockCookie::Issue(fresh)));
        }
        guard.fail(cip.ip, lock.key, now);
        Err(self.refuse(cip.ip))
    }

    /// A refused credential: counted towards `ban-pw`, and when this very attempt trips the ban
    /// the answer already says so ("too many attempts, wait N"), not "wrong password" — the
    /// client learns why the next try will not work either.
    fn refuse(&self, client_ip: IpAddr) -> AuthError {
        match self.state.bans.fail(client_ip) {
            Some(remaining) => AuthError::Banned {
                client_ip,
                remaining,
            },
            None => AuthError::WrongPassword { client_ip },
        }
    }

    /// The sign-in form (`POST act=login`): `uname` + password, or the password alone
    /// (upstream's password-only accounts). The same rules as `?pw=` and Basic (bans included);
    /// API tokens and session tokens are not accepted here: they are not passwords to sign in
    /// with. **Blocking** (argon2 on a cache miss).
    pub fn verify_login(
        &self,
        client_ip: IpAddr,
        uname: Option<&str>,
        pw: &str,
    ) -> Result<UserName, AuthError> {
        if let Some(remaining) = self.state.bans.banned(client_ip) {
            return Err(AuthError::Banned {
                client_ip,
                remaining,
            });
        }
        let user = match uname.map(str::trim).filter(|u| !u.is_empty()) {
            Some(u) => UserName::new(u)
                .ok()
                .filter(|u| self.accounts.exists(u) && self.accounts.verify(u, pw)),
            None => self.account_by_text(pw),
        };
        user.ok_or_else(|| self.refuse(client_ip))
    }

    /// Start a session (sign-in form, or a browser navigation that carried `?pw=`). `user` has
    /// an account (a password just verified); were it not, the session gets a stamp no account
    /// can match, so it never authenticates. Writes the session database: call from a blocking
    /// context.
    pub fn login(&self, user: UserName) -> Issued {
        let stamp = self
            .cred_stamp(&user)
            .unwrap_or_else(|| sessions::CredStamp(rand::random()));
        self.state.sessions.create(user, stamp, self.lifetime)
    }

    /// The account's current credential stamp (see [`sessions::CredStamp`]); `None` when there
    /// is no such account: the configured secret's stamp (`base_stamps`), extended by the hash
    /// of a `chpw` override when there is one. Plain config passwords are re-hashed with fresh
    /// salts at every reload, so the stamp never uses those hashes; it covers the secret *as
    /// configured*, so editing the config password ends the account's sessions.
    fn cred_stamp(&self, user: &UserName) -> Option<sessions::CredStamp> {
        let base = self.base_stamps.get(user)?;
        let Some(phc) = self.accounts.override_phc(user) else {
            return Some(sessions::CredStamp(*base));
        };
        use hmac::{Hmac, Mac};
        let mut m = <Hmac<sha2::Sha256> as Mac>::new_from_slice(self.state.sessions.stamp_key())
            .expect("any key length");
        m.update(b"override");
        m.update(base);
        m.update(phc.as_bytes());
        Some(sessions::CredStamp(m.finalize().into_bytes().into()))
    }

    /// The session if the token is live **and** the account still has the credential the
    /// session was opened with; otherwise the token is revoked.
    fn session_user(&self, tok: &str) -> Option<sessions::Live> {
        let live = self.state.sessions.lookup(tok, self.lifetime)?;
        if self.cred_stamp(&live.user) == Some(live.stamp) {
            return Some(live);
        }
        tracing::info!(
            user = live.user.as_str(),
            "session ended: the account was removed or its password changed"
        );
        self.state.sessions.revoke(tok);
        None
    }

    /// Whether users may change their passwords (`chpw`).
    pub fn chpw_enabled(&self) -> bool {
        self.chpw.is_some()
    }

    /// Whether the config has `[accounts]` (a password sign-in can succeed at all).
    pub fn has_accounts(&self) -> bool {
        !self.config_accounts.is_empty()
    }

    /// Whether identities may come from an IdP header (`idp-h-usr`), i.e. an auth portal in
    /// front of us signs people in.
    pub fn idp_enabled(&self) -> bool {
        !self.idp.user_headers.is_empty()
    }

    /// `logout` / `logout-max` of this snapshot.
    pub fn lifetime(&self) -> Lifetime {
        self.lifetime
    }

    /// `user` sets a new password (`chpw`); on success every session of the account ends (the
    /// caller starts a fresh one for the client that asked). **Blocking** (argon2, file I/O).
    pub fn change_password(
        &self,
        user: Option<&UserName>,
        new: &str,
    ) -> Result<(), chpw::ChpwError> {
        chpw::change(
            self.chpw.as_ref(),
            &self.config_accounts,
            &self.accounts,
            user,
            new,
        )?;
        if let Some(u) = user {
            self.state.sessions.revoke_user(u);
        }
        Ok(())
    }

    /// End one session (log out on this device); unknown tokens are ignored. Blocking (a
    /// database write).
    pub fn logout(&self, token: &str) {
        self.state.sessions.revoke(token);
    }

    /// End every session of `user` (upstream's `act=logout`, "log out everywhere"). How many
    /// ended. Blocking (a database write).
    pub fn logout_everywhere(&self, user: &UserName) -> usize {
        let n = self.state.sessions.revoke_user(user);
        tracing::info!(user = user.as_str(), sessions = n, "logged out everywhere");
        n
    }

    /// Drop expired sessions (housekeeping). Blocking (a database write).
    pub fn sweep_sessions(&self) -> usize {
        self.state.sessions.sweep(self.lifetime)
    }

    /// `?pw=` / `PW:`: a session token (cross-origin clients without cookies), else a password.
    fn by_secret(&self, s: &str) -> Option<(UserName, Via)> {
        if Sessions::looks_like_token(s) {
            return self.session_user(s).map(|l| (l.user, Via::Session));
        }
        self.account_by_text(s).map(|u| (u, Via::Password))
    }

    /// A password as typed into `?pw=`, `PW:` or the sign-in form's password field:
    /// `user:pw` checks exactly that account when such an account exists (as Basic does), else
    /// the whole text is a bare password (upstream's password-only login).
    fn account_by_text(&self, s: &str) -> Option<UserName> {
        if let Some((u, pw)) = s.split_once(':')
            && let Ok(user) = UserName::new(u)
            && self.accounts.exists(&user)
        {
            return self.accounts.verify(&user, pw).then_some(user);
        }
        self.accounts.find_by_password(s)
    }

    /// `user:pw` checks exactly that account when it exists; otherwise upstream's password-only
    /// forms: the whole string, the part after the colon, the part before it.
    fn by_basic(&self, b: &str) -> Option<(UserName, Via)> {
        if let Some((u, pw)) = b.split_once(':')
            && let Ok(user) = UserName::new(u)
            && self.accounts.exists(&user)
        {
            return self
                .accounts
                .verify(&user, pw)
                .then_some((user, Via::Password));
        }
        let mut candidates = vec![b];
        if let Some((u, pw)) = b.split_once(':') {
            candidates.extend([pw, u]);
        }
        candidates
            .into_iter()
            .filter(|c| !c.is_empty())
            .find_map(|c| self.by_secret(c))
    }

    fn idp_identity(&self, p: &Presented<'_>, cip: client_ip::ClientIp) -> Option<Authenticated> {
        let raw = self
            .idp
            .user_headers
            .iter()
            .find_map(|h| (p.header)(h).filter(|v| !v.is_empty()))?;
        // Only the direct TCP peer counts: the IdP headers are set by the proxy we talk to.
        if !self.trusted.contains(p.peer) {
            tracing::warn!(peer = %p.peer, user = raw, "IdP header from an untrusted peer; ignored");
            return None;
        }
        let Ok(user) = UserName::new(raw) else {
            tracing::warn!(user = raw, "IdP sent an invalid user name; ignored");
            return None;
        };
        let header_groups = self
            .idp
            .group_header
            .as_deref()
            .and_then(|h| (p.header)(h))
            .unwrap_or("");
        let seps = &self.idp.group_separators;
        let groups = header_groups
            .split(|c| seps.contains(c))
            .map(str::trim)
            .filter(|g| !g.is_empty())
            .filter_map(|g| GroupName::new(g).ok());
        Some(Authenticated {
            identity: self.identity(Some(user), Some(groups.collect())),
            client_ip: cip.ip,
            ip_source: cip.source,
            via: Via::Idp,
            cookie: CookieAction::Keep,
        })
    }

    /// Config groups of `user` plus any IdP groups.
    fn identity(&self, user: Option<UserName>, extra: Option<BTreeSet<GroupName>>) -> Identity {
        let mut groups = extra.unwrap_or_default();
        if let Some(u) = &user {
            groups.extend(
                self.groups
                    .iter()
                    .filter(|(_, m)| m.contains(u))
                    .map(|(g, _)| g.clone()),
            );
        }
        Identity {
            user,
            groups,
            share: None,
            scope: None,
        }
    }
}

/// The password given as `?pw=` or, without one, the `PW:` header (empty = none).
/// Whether a request presents something [`Authenticator::authenticate`] or
/// [`Authenticator::authenticate_visitor`] may run argon2 on: an explicit password (`?pw=`,
/// `PW:`), HTTP Basic, or an encoded share password. Session cookies, API tokens, unlock
/// cookies and anonymous requests never hash, so callers that bound hashing work (fp-http's
/// auth gate) must not make *those* wait behind a wrong-password flood.
pub fn may_hash<'a>(url_pw: Option<&'a str>, header: &dyn Fn(&str) -> Option<&'a str>) -> bool {
    explicit_pw(url_pw, header).is_some()
        || header("authorization").is_some_and(|h| {
            h.trim_start()
                .split_once(' ')
                .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
        })
        || header(SHARE_PW_HEADER).is_some_and(|s| !s.is_empty())
}

fn explicit_pw<'a>(
    url_pw: Option<&'a str>,
    header: &dyn Fn(&str) -> Option<&'a str>,
) -> Option<&'a str> {
    url_pw
        .filter(|s| !s.is_empty())
        .or_else(|| header(PW_HEADER).filter(|s| !s.is_empty()))
}

fn decode_basic(h: &str) -> Option<String> {
    let (scheme, b64) = h.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .ok()?;
    String::from_utf8(raw).ok()
}

#[cfg(test)]
mod tests;
