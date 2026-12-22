use std::collections::HashMap;

use super::*;

const PROXY: &str = "10.89.2.1";
const NOW: i64 = 1_800_000_000;

fn auth() -> Authenticator {
    let cfg = Config::from_str(
        "t.conf",
        "[global]\n  xff-src: 10.89.2.1/32\n  idp-h-usr: Remote-User\n  idp-h-grp: Remote-Groups\n  bauth-last\n  ban-pw: 2,60,10\n\
         [accounts]\n  admin: s3cret\n  bob: hunter2\n[groups]\n  admin: admin\n",
    )
    .unwrap();
    let st = AuthState::new(&cfg);
    Authenticator::new(&cfg, st).unwrap()
}

struct Req {
    peer: &'static str,
    url_pw: Option<&'static str>,
    cookie: Option<&'static str>,
    headers: HashMap<&'static str, String>,
    share: Option<(fp_vfs::ShareKey, String)>,
}

fn req(peer: &'static str) -> Req {
    Req {
        peer,
        url_pw: None,
        cookie: None,
        headers: HashMap::new(),
        share: None,
    }
}

impl Req {
    fn h(mut self, k: &'static str, v: &str) -> Self {
        self.headers.insert(k, v.to_owned());
        self
    }
    fn basic(self, s: &str) -> Self {
        let v = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(s)
        );
        self.h("authorization", &v)
    }
    fn run(&self, a: &Authenticator) -> Result<Authenticated, AuthError> {
        let headers = &self.headers;
        let header = |k: &str| headers.get(k).map(String::as_str);
        a.authenticate(&Presented {
            peer: self.peer.parse().unwrap(),
            url_pw: self.url_pw,
            cookie: self.cookie,
            header: &header,
        })
    }
    /// The same request under the share prefix (the cookie is not even handed over).
    fn visit(&self, a: &Authenticator) -> Result<Visitor, AuthError> {
        let headers = &self.headers;
        let header = |k: &str| headers.get(k).map(String::as_str);
        a.authenticate_visitor(&Visit {
            peer: self.peer.parse().unwrap(),
            url_pw: self.url_pw,
            header: &header,
            lock: self
                .share
                .as_ref()
                .map(|(key, pw_hash)| crate::ShareLock { key, pw_hash }),
            unlock_cookie: None,
            now: NOW,
        })
    }
}

fn user(r: &Result<Authenticated, AuthError>) -> Option<&str> {
    r.as_ref()
        .ok()?
        .identity
        .user
        .as_ref()
        .map(UserName::as_str)
}

#[test]
fn password_sources() {
    let a = auth();
    let mut r = req("1.2.3.4");
    r.url_pw = Some("s3cret");
    assert_eq!(user(&r.run(&a)), Some("admin"));
    assert_eq!(
        user(&req("1.2.3.4").h("pw", "hunter2").run(&a)),
        Some("bob")
    );
    // Basic: user:pw, bare pw, pw:x.
    assert_eq!(
        user(&req("1.2.3.4").basic("bob:hunter2").run(&a)),
        Some("bob")
    );
    assert_eq!(user(&req("1.2.3.4").basic("hunter2").run(&a)), Some("bob"));
    assert_eq!(
        user(&req("1.2.3.4").basic("hunter2:x").run(&a)),
        Some("bob")
    );
    assert_eq!(
        user(&req("1.2.3.4").basic("x:hunter2").run(&a)),
        Some("bob")
    );
    // A named account with the wrong password is wrong, even if the password is someone else's.
    assert!(matches!(
        req("1.2.3.4").basic("bob:s3cret").run(&a),
        Err(AuthError::WrongPassword { .. })
    ));
    let anon = req("1.2.3.4").run(&a).unwrap();
    assert_eq!((anon.identity.user, anon.via), (None, Via::Anonymous));
}

#[test]
fn config_groups_attach_to_users() {
    let a = auth();
    let r = req("1.2.3.4").h("pw", "s3cret").run(&a).unwrap();
    assert!(
        r.identity
            .groups
            .contains(&GroupName::new("admin").unwrap())
    );
}

#[test]
fn wrong_password_is_an_error_and_bans() {
    let a = auth();
    let wrong = req("5.5.5.5").h("pw", "guess");
    assert!(matches!(
        wrong.run(&a),
        Err(AuthError::WrongPassword { .. })
    ));
    assert!(matches!(
        wrong.run(&a),
        Err(AuthError::WrongPassword { .. })
    ));
    assert!(
        matches!(wrong.run(&a), Err(AuthError::Banned { .. })),
        "the third failure triggers the ban, and its answer already says so"
    );
    // Now even the right password is refused from that IP; others are unaffected.
    assert!(matches!(
        req("5.5.5.5").h("pw", "s3cret").run(&a),
        Err(AuthError::Banned { .. })
    ));
    assert_eq!(
        user(&req("6.6.6.6").h("pw", "s3cret").run(&a)),
        Some("admin")
    );
}

#[test]
fn idp_only_from_the_trusted_proxy() {
    let a = auth();
    let r = req(PROXY)
        .h("remote-user", "alice")
        .h("remote-groups", "user|admin")
        .run(&a)
        .unwrap();
    assert_eq!(r.via, Via::Idp);
    assert_eq!(r.identity.user.unwrap().as_str(), "alice");
    let g: Vec<_> = r.identity.groups.iter().map(GroupName::as_str).collect();
    assert_eq!(g, ["admin", "user"]);
    // Same headers straight from the internet: ignored.
    let r = req("8.8.8.8").h("remote-user", "alice").run(&a).unwrap();
    assert_eq!(r.via, Via::Anonymous);
    // Invalid names are not accepted.
    assert_eq!(
        req(PROXY).h("remote-user", "a,b").run(&a).unwrap().via,
        Via::Anonymous
    );
}

#[test]
fn idp_wins_over_a_stale_explicit_password() {
    let a = auth();
    let r = req(PROXY)
        .h("pw", "old")
        .h("remote-user", "alice")
        .run(&a)
        .unwrap();
    assert_eq!(r.via, Via::Idp);
}

#[test]
fn client_ip_comes_from_the_right_of_the_chain() {
    let a = auth();
    let r = req(PROXY)
        .h("x-forwarded-for", "1.1.1.1, 9.9.9.9")
        .run(&a)
        .unwrap();
    assert_eq!(r.client_ip.to_string(), "9.9.9.9");
}

#[test]
fn cookie_is_a_session_token_only() {
    let a = auth();
    let tok = a.login(UserName::new("bob").unwrap()).token;
    let tok: &'static str = Box::leak(tok.expose().to_owned().into_boxed_str());
    let mut r = req("1.2.3.4");
    r.cookie = Some(tok);
    let out = r.run(&a).unwrap();
    assert_eq!(
        (out.identity.user.unwrap().as_str(), out.via),
        ("bob", Via::Session)
    );

    // An upstream-style password cookie is not tried, not counted, and gets cleared.
    r.cookie = Some("hunter2");
    for _ in 0..5 {
        let out = r.run(&a).unwrap();
        assert!(out.cookie == CookieAction::Clear && out.identity.user.is_none());
    }
    r.cookie = Some("x");
    assert!(
        r.run(&a).unwrap().cookie == CookieAction::Keep,
        "upstream's logged-out marker is not an error"
    );
}

#[test]
fn bauth_last_lets_the_cookie_win() {
    let a = auth();
    let tok = a.login(UserName::new("admin").unwrap()).token;
    let tok: &'static str = Box::leak(tok.expose().to_owned().into_boxed_str());
    let mut r = req("1.2.3.4").basic("bob:hunter2");
    r.cookie = Some(tok);
    assert_eq!(user(&r.run(&a)), Some("admin"));
}

#[test]
fn share_passwords_unlock_only_their_share() {
    let a = auth();
    let key = fp_vfs::ShareKey::new("k1").unwrap();
    let phc = crate::password::hash_password("sharepw").unwrap();
    let in_share = |r: Req| Req {
        share: Some((key.clone(), phc.clone())),
        ..r
    };
    let unlocked =
        |r: &Result<Visitor, AuthError>| r.as_ref().ok().and_then(|v| v.unlocked.clone());

    // ?pw=, PW:, Basic (`x:pw`, `pw`) all unlock; anonymous otherwise
    let mut r = in_share(req("1.2.3.4"));
    r.url_pw = Some("sharepw");
    let res = r.visit(&a);
    assert_eq!(unlocked(&res), Some(key.clone()));
    let id = res.unwrap().identity();
    assert_eq!((id.user, id.share), (None, Some(key.clone())));
    assert!(unlocked(&in_share(req("1.2.3.4")).h("pw", "sharepw").visit(&a)).is_some());
    assert!(unlocked(&in_share(req("1.2.3.4")).basic("x:sharepw").visit(&a)).is_some());
    assert!(unlocked(&in_share(req("1.2.3.4")).basic("sharepw").visit(&a)).is_some());
    // cached: the second check is the same answer
    assert!(unlocked(&in_share(req("1.2.3.4")).h("pw", "sharepw").visit(&a)).is_some());
    // no password given: anonymous (the VFS then asks for it)
    assert_eq!(unlocked(&in_share(req("1.2.3.4")).visit(&a)), None);

    // outside the share the same password is just a wrong password
    let res = req("1.2.3.5").h("pw", "sharepw").run(&a);
    assert!(matches!(res, Err(AuthError::WrongPassword { .. })));
    // a wrong share password is a wrong password (and counts towards a ban)
    let res = in_share(req("1.2.3.5")).h("pw", "nope").visit(&a);
    assert!(matches!(res, Err(AuthError::WrongPassword { .. })));
}

/// Under the share prefix nothing but the share password counts (docs/SECURITY.md): an account
/// password is a wrong share password, a session cookie, IdP headers and API tokens are not
/// even read, and on a share without a password every secret is ignored.
#[test]
fn share_visitors_are_anonymous() {
    let a = auth();
    let key = fp_vfs::ShareKey::new("k1k1k1k1k1k1").unwrap();
    let phc = crate::password::hash_password("sharepw").unwrap();
    let locked = |r: Req| Req {
        share: Some((key.clone(), phc.clone())),
        ..r
    };
    let anon = |r: Result<Visitor, AuthError>| {
        let id = r.expect("a visitor").identity();
        id.user.is_none() && id.groups.is_empty() && id.scope.is_none()
    };
    // an account password inside a password share: wrong, not a sign-in
    let res = locked(req("1.2.3.6")).h("pw", "hunter2").visit(&a);
    assert!(matches!(res, Err(AuthError::WrongPassword { .. })));
    // a live session cookie, the proxy's Remote-User, a Bearer token: still anonymous
    let tok = a.login(UserName::new("bob").unwrap()).token;
    let mut r = req(PROXY)
        .h("remote-user", "admin")
        .h("remote-groups", "admin");
    r.cookie = Some(Box::leak(tok.expose().to_owned().into_boxed_str()));
    let r = r.h("authorization", "Bearer fpt_whatever");
    assert!(anon(r.visit(&a)), "public share");
    // with the share password as well: unlocked, and still nobody
    let mut r = locked(req(PROXY).h("remote-user", "admin"));
    r.url_pw = Some("sharepw");
    let v = r.visit(&a).unwrap();
    assert_eq!(v.unlocked, Some(key.clone()));
    assert!(v.identity().user.is_none());
    // a public share ignores a stray password (a visitor's saved one from another share)
    assert!(anon(req("1.2.3.8").h("pw", "anything").visit(&a)));
    assert!(anon(req("1.2.3.8").basic("bob:hunter2").visit(&a)));
}

/// `shr-pw-ip`: past N wrong share passwords the client gets `ShareThrottled` before any
/// check, even with the right password; `shr-pw-key` closes the share to everyone.
#[test]
fn share_passwords_are_throttled() {
    let cfg = Config::from_str(
        "t.conf",
        "[global]\n  ban-pw: no\n  shr-pw-ip: 2,10\n  shr-pw-key: 3,10\n",
    )
    .unwrap();
    let a = Authenticator::new(&cfg, AuthState::new(&cfg)).unwrap();
    let key = fp_vfs::ShareKey::new("k1k1k1k1k1k1").unwrap();
    let phc = crate::password::hash_password("sharepw").unwrap();
    let try_pw = |ip: &'static str, pw: &str| {
        Req {
            share: Some((key.clone(), phc.clone())),
            ..req(ip)
        }
        .h("pw", pw)
        .visit(&a)
    };
    let throttled = |r: Result<Visitor, AuthError>| match r {
        Err(AuthError::ShareThrottled { retry_after, .. }) => {
            assert!(retry_after.as_secs() > 590 && retry_after.as_secs() <= 600);
            true
        }
        _ => false,
    };
    assert!(matches!(
        try_pw("1.1.1.1", "a"),
        Err(AuthError::WrongPassword { .. })
    ));
    assert!(matches!(
        try_pw("1.1.1.1", "b"),
        Err(AuthError::WrongPassword { .. })
    ));
    assert!(
        throttled(try_pw("1.1.1.1", "sharepw")),
        "even the right one"
    );
    // another client still may; its miss fills the share's window
    assert!(try_pw("2.2.2.2", "sharepw").unwrap().unlocked.is_some());
    assert!(matches!(
        try_pw("2.2.2.2", "c"),
        Err(AuthError::WrongPassword { .. })
    ));
    assert!(
        throttled(try_pw("3.3.3.3", "sharepw")),
        "the share is closed to everyone"
    );
}

/// The unlock cookie (share_unlock.rs): a password that unlocks earns one; it alone then
/// unlocks (no password, no limit counted); it dies with a password change; a wrong one is
/// cleared; it never unlocks another share.
#[test]
fn share_unlock_cookie_flow() {
    let a = auth();
    let (k1, k2) = (
        fp_vfs::ShareKey::new("k1k1k1k1k1k1").unwrap(),
        fp_vfs::ShareKey::new("k2k2k2k2k2k2").unwrap(),
    );
    let phc = crate::password::hash_password("p & #%+: ü").unwrap();
    let visit = |key: &fp_vfs::ShareKey, pw_hash: &str, pw: Option<&str>, cookie: Option<&str>| {
        let none = |_: &str| -> Option<&str> { None };
        a.authenticate_visitor(&Visit {
            peer: "1.2.3.4".parse().unwrap(),
            url_pw: pw,
            header: &none,
            lock: Some(ShareLock { key, pw_hash }),
            unlock_cookie: cookie,
            now: NOW,
        })
    };
    let v = visit(&k1, &phc, Some("p & #%+: ü"), None).unwrap();
    let UnlockCookie::Issue(c) = v.cookie else {
        panic!("no cookie issued: {:?}", v.cookie)
    };
    let again = visit(&k1, &phc, None, Some(&c)).unwrap();
    assert_eq!(
        (again.unlocked, again.cookie),
        (Some(k1.clone()), UnlockCookie::Keep)
    );
    // another share with the same password hash: the cookie is bound to its key
    let other = visit(&k2, &phc, None, Some(&c)).unwrap();
    assert_eq!((other.unlocked, other.cookie), (None, UnlockCookie::Clear));
    // the owner changed the password: the old cookie is cleared and the prompt comes back
    let phc2 = crate::password::hash_password("new one").unwrap();
    let changed = visit(&k1, &phc2, None, Some(&c)).unwrap();
    assert_eq!(
        (changed.unlocked, changed.cookie),
        (None, UnlockCookie::Clear)
    );
    assert!(
        visit(&k1, &phc, None, Some("v1.1.junk"))
            .unwrap()
            .unlocked
            .is_none()
    );
}

// ---- chpw: users changing their own password ----

fn chpw_auth(dir: &std::path::Path, bob_pw: &str, extra: &str) -> Authenticator {
    let cfg = Config::from_str(
        "t.conf",
        &format!(
            "[global]\n  chpw\n  chpw-db: {}/pw.json\n  chpw-no: carol\n{extra}\
             [accounts]\n  admin: s3cret\n  bob: {bob_pw}\n  carol: carolpw1\n",
            dir.display()
        ),
    )
    .unwrap();
    let st = AuthState::new(&cfg);
    Authenticator::new(&cfg, st).unwrap()
}

fn pw_login(a: &Authenticator, pw: &'static str) -> Option<String> {
    let mut r = req("127.0.0.1");
    r.url_pw = Some(pw);
    user(&r.run(a)).map(str::to_owned)
}

#[test]
fn chpw_replaces_the_password_at_once_and_survives_a_reload() {
    use crate::chpw::ChpwError as E;
    let d = tempfile::tempdir().unwrap();
    let a = chpw_auth(d.path(), "hunter2", "");
    let bob = UserName::new("bob").unwrap();
    // the old password is cached by the first login: the change must still kill it
    assert_eq!(pw_login(&a, "hunter2").as_deref(), Some("bob"));
    let tok = a.login(bob.clone()).token;

    assert_eq!(a.change_password(None, "longenough"), Err(E::NotAnAccount));
    let ghost = UserName::new("ghost").unwrap();
    assert_eq!(
        a.change_password(Some(&ghost), "longenough"),
        Err(E::NotAnAccount)
    );
    let carol = UserName::new("carol").unwrap();
    assert_eq!(
        a.change_password(Some(&carol), "longenough"),
        Err(E::Denied)
    );
    assert_eq!(a.change_password(Some(&bob), "short"), Err(E::TooShort(8)));
    assert_eq!(a.change_password(Some(&bob), "s3cret"), Err(E::TooShort(8)));
    assert_eq!(a.change_password(Some(&bob), "carolpw1"), Err(E::Taken));

    a.change_password(Some(&bob), "correct horse").unwrap();
    assert_eq!(
        pw_login(&a, "hunter2"),
        None,
        "old password must stop working"
    );
    assert_eq!(pw_login(&a, "correct horse").as_deref(), Some("bob"));
    let mut r = req("127.0.0.1");
    r.cookie = Some(Box::leak(tok.expose().to_owned().into_boxed_str()));
    assert_eq!(user(&r.run(&a)), None, "the account's sessions end");
    assert_eq!(a.change_password(Some(&bob), "correct horse"), Err(E::Same));

    // the store holds hashes only
    let raw = std::fs::read_to_string(d.path().join("pw.json")).unwrap();
    assert!(
        !raw.contains("correct horse") && !raw.contains("hunter2"),
        "{raw}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(d.path().join("pw.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "store readable by others");
    }

    // a new config load (same config password) keeps the change
    let a2 = chpw_auth(d.path(), "hunter2", "");
    assert_eq!(pw_login(&a2, "correct horse").as_deref(), Some("bob"));
    assert_eq!(pw_login(&a2, "hunter2"), None);

    // the admin edits bob's config password: that resets the account
    let a3 = chpw_auth(d.path(), "newadminpw", "");
    assert_eq!(pw_login(&a3, "correct horse"), None);
    assert_eq!(pw_login(&a3, "newadminpw").as_deref(), Some("bob"));

    // chpw off: the store is ignored, config passwords apply
    let cfg = Config::from_str("t.conf", "[accounts]\n  bob: hunter2\n").unwrap();
    let a4 = Authenticator::new(&cfg, AuthState::new(&cfg)).unwrap();
    assert!(!a4.chpw_enabled());
    assert_eq!(
        a4.change_password(Some(&bob), "longenough"),
        Err(E::Disabled)
    );
}

#[test]
fn chpw_needs_a_store() {
    let cfg = Config::from_str("t.conf", "[global]\n  chpw\n[accounts]\n  bob: hunter2\n").unwrap();
    assert!(matches!(
        Authenticator::new(&cfg, AuthState::new(&cfg)),
        Err(password::SetupError::ChpwNoStore)
    ));
}

/// Audit F9: a session lives only as long as the credential it was opened with. A reload with
/// the same config keeps it (plain passwords are re-hashed with new salts, which must not
/// matter); a changed password or a removed account ends it, as upstream's password cookie would.
#[test]
fn sessions_end_when_the_account_changes() {
    let conf = |accounts: &str| {
        Config::from_str(
            "t.conf",
            &format!("[global]\n  ban-pw: no\n[accounts]\n{accounts}"),
        )
        .unwrap()
    };
    let cfg = conf("  bob: hunter2\n  eve: evepw\n");
    let st = AuthState::new(&cfg);
    let a = Authenticator::new(&cfg, st.clone()).unwrap();
    let bob = |a: &Authenticator, tok: &'static str| {
        let mut r = req("1.2.3.4");
        r.cookie = Some(tok);
        r.run(a)
            .unwrap()
            .identity
            .user
            .map(|u| u.as_str().to_owned())
    };
    let leak =
        |t: SessionToken| -> &'static str { Box::leak(t.expose().to_owned().into_boxed_str()) };
    let t1 = leak(a.login(UserName::new("bob").unwrap()).token);
    let t2 = leak(a.login(UserName::new("eve").unwrap()).token);
    assert_eq!(bob(&a, t1).as_deref(), Some("bob"));

    // the same config reloaded: sessions survive
    let a = Authenticator::new(&cfg, st.clone()).unwrap();
    assert_eq!(bob(&a, t1).as_deref(), Some("bob"));
    assert_eq!(bob(&a, t2).as_deref(), Some("eve"));

    // bob's password changed in the config, eve removed: both sessions end (and stay ended)
    let a = Authenticator::new(&conf("  bob: newpw\n"), st.clone()).unwrap();
    assert_eq!(bob(&a, t1), None);
    assert_eq!(bob(&a, t2), None);
    let a = Authenticator::new(&cfg, st).unwrap();
    assert_eq!(bob(&a, t1), None, "revoked, not merely mismatched");
    // the token as a `?pw=` value goes the same way
    let mut r = req("1.2.3.4");
    r.url_pw = Some(t2);
    assert!(r.run(&a).is_err() || r.run(&a).unwrap().identity.user.is_none());
}

/// An authenticator on a config with a `hist` (so sessions persist), as a fresh process would
/// build it: a new `AuthState` each call.
fn persistent_auth(hist: &std::path::Path, accounts: &str) -> Authenticator {
    let cfg = Config::from_str(
        "t.conf",
        &format!(
            "[global]\n  hist: {}\n  ban-pw: 3,60,10\n[accounts]\n{accounts}",
            hist.display()
        ),
    )
    .unwrap();
    let st = AuthState::new(&cfg);
    Authenticator::new(&cfg, st).unwrap()
}

fn with_cookie(a: &Authenticator, tok: &str) -> Option<String> {
    let headers = HashMap::<&str, String>::new();
    let header = |k: &str| headers.get(k).map(String::as_str);
    a.authenticate(&Presented {
        peer: "1.2.3.4".parse().unwrap(),
        url_pw: None,
        cookie: Some(tok),
        header: &header,
    })
    .ok()?
    .identity
    .user
    .map(|u| u.as_str().to_owned())
}

/// The restart case end to end: sessions and their credential stamps (plain-text and hashed
/// passwords) mean the same to the next process; a config password edit still ends them.
#[test]
fn sessions_survive_a_restart_and_end_on_a_config_password_change() {
    let d = tempfile::tempdir().unwrap();
    let phc = crate::password::hash_password("evepw").unwrap();
    let accts = format!("  bob: hunter2\n  eve: {phc}\n");
    let a = persistent_auth(d.path(), &accts);
    let bob = a.login(UserName::new("bob").unwrap()).token;
    let eve = a.login(UserName::new("eve").unwrap()).token;
    assert_eq!(with_cookie(&a, bob.expose()).as_deref(), Some("bob"));
    drop(a);

    // "restart": everything rebuilt from the files
    let a = persistent_auth(d.path(), &accts);
    assert_eq!(
        with_cookie(&a, bob.expose()).as_deref(),
        Some("bob"),
        "still signed in"
    );
    assert_eq!(with_cookie(&a, eve.expose()).as_deref(), Some("eve"));
    drop(a);

    // the admin changes bob's password in the config: his sessions end, eve's do not
    let a = persistent_auth(d.path(), &accts.replace("hunter2", "hunter3"));
    assert_eq!(with_cookie(&a, bob.expose()), None);
    assert_eq!(with_cookie(&a, eve.expose()).as_deref(), Some("eve"));
}

#[test]
fn sign_in_forms_and_logout() {
    let d = tempfile::tempdir().unwrap();
    let a = persistent_auth(d.path(), "  bob: hunter2\n  eve: hunter3\n");
    let ip: std::net::IpAddr = "7.7.7.7".parse().unwrap();
    // username + password, password only, `user:pw` in the password field
    let ok = |u: Option<&str>, pw: &str| a.verify_login(ip, u, pw).map(|u| u.as_str().to_owned());
    assert_eq!(ok(Some("bob"), "hunter2").as_deref(), Ok("bob"));
    assert_eq!(ok(None, "hunter3").as_deref(), Ok("eve"));
    assert_eq!(ok(Some(""), "bob:hunter2").as_deref(), Ok("bob"));
    // `?pw=user:pw` works like Basic
    let mut r = req("1.2.3.4");
    r.url_pw = Some("bob:hunter2");
    assert_eq!(user(&r.run(&a)), Some("bob"));
    // a named account with another account's password is wrong; so is an unknown name
    assert!(matches!(
        a.verify_login(ip, Some("bob"), "hunter3"),
        Err(AuthError::WrongPassword { .. })
    ));
    assert!(matches!(
        a.verify_login(ip, Some("nobody"), "hunter3"),
        Err(AuthError::WrongPassword { .. })
    ));
    // more than `ban-pw: 3` failures ban, and that attempt says so; then even the right one fails
    assert!(a.verify_login(ip, None, "nope2").is_err());
    assert!(matches!(
        a.verify_login(ip, None, "nope"),
        Err(AuthError::Banned { .. })
    ));
    assert!(matches!(
        a.verify_login(ip, Some("bob"), "hunter2"),
        Err(AuthError::Banned { .. })
    ));

    // `?pw=x` logs this browser out: its session ends, the cookie is cleared, no ban strike
    let t = a.login(UserName::new("bob").unwrap()).token;
    let other = a.login(UserName::new("bob").unwrap()).token;
    let tok: &'static str = Box::leak(t.expose().to_owned().into_boxed_str());
    for _ in 0..5 {
        let mut r = req("8.8.8.8");
        r.url_pw = Some("x");
        r.cookie = Some(tok);
        let out = r.run(&a).unwrap();
        assert_eq!((out.identity.user, out.cookie), (None, CookieAction::Clear));
    }
    assert_eq!(with_cookie(&a, tok), None);
    assert_eq!(
        with_cookie(&a, other.expose()).as_deref(),
        Some("bob"),
        "only this browser"
    );
    assert!(a.state().bans.banned("8.8.8.8".parse().unwrap()).is_none());

    // log out everywhere
    let third = a.login(UserName::new("bob").unwrap()).token;
    let eve = a.login(UserName::new("eve").unwrap()).token;
    assert_eq!(a.logout_everywhere(&UserName::new("bob").unwrap()), 2);
    assert_eq!(with_cookie(&a, other.expose()), None);
    assert_eq!(with_cookie(&a, third.expose()), None);
    assert_eq!(with_cookie(&a, eve.expose()).as_deref(), Some("eve"));
}

/// fp-http's auth gate keys off this: only a presented password may hash. A session cookie,
/// a token or nothing at all must never queue behind a wrong-password flood.
#[test]
fn only_presented_passwords_may_hash() {
    fn hs(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<&'static str> {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(k))
                .map(|(_, v)| *v)
        }
    }
    let none = hs(&[]);
    assert!(!crate::may_hash(None, &none));
    assert!(!crate::may_hash(Some(""), &none));
    assert!(crate::may_hash(Some("x"), &none));
    assert!(crate::may_hash(None, &hs(&[("pw", "x")])));
    assert!(crate::may_hash(
        None,
        &hs(&[("authorization", "Basic YTpi")])
    ));
    assert!(crate::may_hash(None, &hs(&[("x-fp-pw", "x")])));
    assert!(!crate::may_hash(
        None,
        &hs(&[("authorization", "Bearer fpt_x")])
    ));
    assert!(!crate::may_hash(None, &hs(&[("cookie", "cppws=abc")])));
}
