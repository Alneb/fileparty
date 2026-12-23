//! Client bans: wrong passwords (`ban-pw`) and the other offences upstream bans for (`ban-pwc`,
//! `ban-404`, `ban-403`, `ban-422`, `ban-url`). Each [`Strike`] kind counts on its own within its
//! own window; whichever kind exceeds its limit bans the client from everything.
//!
//! Keyed by the *trusted* client IP (see `client_ip`), never by a header the client controls;
//! IPv6 clients are banned per /64, since one host usually owns the whole prefix.

use std::collections::VecDeque;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use fp_config::global::{BanPolicy, Strikes, canonical_ip};

/// What a client did. The policy for each comes from the config.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Strike {
    WrongPassword,
    PasswordChange,
    NotFound,
    Forbidden,
    Invalid,
    /// A 403/404/422 on a `sus-urls` path (scanners: `.php`, `wp-admin/`).
    SusUrl,
}

#[derive(Default)]
struct Count {
    times: VecDeque<Instant>,
    /// The previous offence's detail (path, password): repeating it does not count again, as
    /// upstream (`Garda(uniq=True)`): a page that reloads one missing image is not a scanner.
    prev: Option<String>,
}

pub struct Bans {
    pw: Option<BanPolicy>,
    strikes: Strikes,
    counts: DashMap<(IpAddr, Strike), Count>,
    until: DashMap<IpAddr, Instant>,
    /// Bans given since the start (`cpp_total_bans`).
    total: std::sync::atomic::AtomicU64,
}

impl Bans {
    pub fn new(pw: Option<BanPolicy>) -> Bans {
        Bans::with_strikes(pw, Strikes::default())
    }

    pub fn with_strikes(pw: Option<BanPolicy>, strikes: Strikes) -> Bans {
        Bans {
            pw,
            strikes,
            counts: DashMap::new(),
            until: DashMap::new(),
            total: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub fn policy(&self, k: Strike) -> Option<BanPolicy> {
        match k {
            Strike::WrongPassword => self.pw,
            Strike::PasswordChange => self.strikes.pwc,
            Strike::NotFound => self.strikes.e404,
            Strike::Forbidden => self.strikes.e403,
            Strike::Invalid => self.strikes.e422,
            Strike::SusUrl => self.strikes.url,
        }
    }

    /// Remaining ban time, if banned.
    pub fn banned(&self, ip: IpAddr) -> Option<Duration> {
        let k = key(ip);
        let until = *self.until.get(&k)?;
        let left = until.checked_duration_since(Instant::now());
        if left.is_none() {
            self.until.remove(&k);
            self.counts.retain(|(i, _), _| *i != k);
        }
        left
    }

    /// Record a wrong password; returns the ban length if this one triggered a ban.
    pub fn fail(&self, ip: IpAddr) -> Option<Duration> {
        self.strike(ip, Strike::WrongPassword, None)
    }

    /// Record an offence (`detail`: what was hit, for the repeat filter); returns the ban length
    /// if this one triggered a ban.
    pub fn strike(&self, ip: IpAddr, kind: Strike, detail: Option<&str>) -> Option<Duration> {
        let p = self.policy(kind)?;
        let now = Instant::now();
        let k = key(ip);
        let mut c = self.counts.entry((k, kind)).or_default();
        if let Some(d) = detail {
            if c.prev.as_deref() == Some(d) {
                return None;
            }
            c.prev = Some(d.to_owned());
        }
        c.times.push_back(now);
        while c
            .times
            .front()
            .is_some_and(|t| now.duration_since(*t) > p.window)
        {
            c.times.pop_front();
        }
        if c.times.len() > p.max_failures as usize {
            c.times.clear();
            drop(c);
            self.until.insert(k, now + p.ban);
            self.total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Some(p.ban);
        }
        None
    }

    /// Clients banned right now (`cpp_active_bans`).
    pub fn active(&self) -> usize {
        let now = Instant::now();
        self.until.iter().filter(|u| *u.value() > now).count()
    }

    /// Bans given since the start (`cpp_total_bans`).
    pub fn total(&self) -> u64 {
        self.total.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Forget clients with neither a ban nor recent strikes; run periodically.
    pub fn sweep(&self) {
        let now = Instant::now();
        self.until.retain(|_, u| *u > now);
        self.counts.retain(|(_, kind), c| {
            let w = self.policy(*kind).map_or(Duration::ZERO, |p| p.window);
            c.times.back().is_some_and(|t| now.duration_since(*t) <= w)
        });
    }
}

fn key(ip: IpAddr) -> IpAddr {
    match canonical_ip(ip) {
        IpAddr::V6(v6) => {
            let mut s = v6.segments();
            s[4..].fill(0);
            IpAddr::from(s)
        }
        v4 => v4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ban_after_n_failures_per_prefix() {
        let b = Bans::new(Some(BanPolicy {
            max_failures: 2,
            window: Duration::from_secs(60),
            ban: Duration::from_secs(600),
        }));
        let ip: IpAddr = "2001:db8::1".parse().unwrap();
        assert!(b.fail(ip).is_none());
        assert!(b.fail(ip).is_none());
        assert!(b.banned(ip).is_none());
        // A different host in the same /64 continues the count.
        assert_eq!(
            b.fail("2001:db8::99".parse().unwrap()),
            Some(Duration::from_secs(600))
        );
        assert!(b.banned(ip).is_some());
        assert!(b.banned("2001:db8:1::1".parse().unwrap()).is_none());
        assert!(Bans::new(None).fail(ip).is_none(), "ban-pw: no");
    }

    #[test]
    fn strikes_count_per_kind_skip_repeats_and_ban_everything() {
        let p = |n| {
            Some(BanPolicy {
                max_failures: n,
                window: Duration::from_secs(60),
                ban: Duration::from_secs(600),
            })
        };
        let strikes = Strikes {
            e404: p(2),
            e403: p(5),
            ..Strikes::default()
        };
        let b = Bans::with_strikes(p(9), strikes);
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        // the same missing path again and again is one strike
        for _ in 0..10 {
            assert!(b.strike(ip, Strike::NotFound, Some("a.png")).is_none());
        }
        // a 403 does not add to the 404 count
        assert!(b.strike(ip, Strike::Forbidden, Some("x")).is_none());
        assert!(b.strike(ip, Strike::NotFound, Some("b.png")).is_none());
        assert_eq!(
            b.strike(ip, Strike::NotFound, Some("c.png")),
            Some(Duration::from_secs(600))
        );
        assert!(b.banned(ip).is_some(), "a 404 ban bans everything");
        assert!(b.banned("192.0.2.2".parse().unwrap()).is_none());
        let off = Strikes {
            e404: None,
            ..Strikes::default()
        };
        let b = Bans::with_strikes(None, off);
        for i in 0..100 {
            assert!(
                b.strike(ip, Strike::NotFound, Some(&i.to_string()))
                    .is_none()
            );
        }
    }
}
