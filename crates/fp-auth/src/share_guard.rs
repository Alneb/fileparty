//! Brute-force limits for share passwords (`shr-pw-ip`, `shr-pw-key`; docs/SECURITY.md §52).
//!
//! A share link is public by design, so its password is the only secret between the internet and
//! the files; upstream limits guessing only through the generic `ban-pw` (per IP, 9 per hour).
//! Here two fixed windows count wrong share passwords: one per client IP (all shares together)
//! and one per share key (all clients together, which a botnet spreading its guesses cannot get
//! around). Once either is full the request is answered 429 with `Retry-After` **before** any
//! password is hashed, so a blocked guess costs no argon2 and teaches nothing. The general
//! `ban-pw` still counts every wrong share password too.
//!
//! In memory only: a restart forgets the counts, which costs an attacker a restart they cannot
//! cause. The per-key table holds only keys of real password shares; the per-IP table is pruned
//! of finished windows whenever it grows, so a flood of addresses cannot grow it without bound.

use std::collections::HashMap;
use std::hash::Hash;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use fp_config::global::{FailLimit, ShareRules};
use fp_vfs::ShareKey;

/// Past this many tracked IPs, finished windows are dropped on the next failure.
const PRUNE_ABOVE: usize = 1024;

/// One fixed window: failures since `start`.
#[derive(Debug, Clone, Copy)]
struct Window {
    start: Instant,
    fails: u32,
}

/// Failure counts per `K` under one [`FailLimit`] (`None` = this table is off).
#[derive(Debug)]
struct Counter<K> {
    limit: Option<FailLimit>,
    map: Mutex<HashMap<K, Window>>,
}

impl<K: Eq + Hash + Clone> Counter<K> {
    fn new(limit: Option<FailLimit>) -> Self {
        Counter {
            limit,
            map: Mutex::new(HashMap::new()),
        }
    }

    /// `Some(wait)` while `k` has used up its window.
    fn blocked(&self, k: &K, now: Instant) -> Option<Duration> {
        let l = self.limit?;
        let m = self.map.lock().unwrap();
        let w = m.get(k)?;
        let end = w.start + l.window;
        (w.fails >= l.max_failures && now < end).then(|| end - now)
    }

    fn fail(&self, k: &K, now: Instant) {
        let Some(l) = self.limit else { return };
        let mut m = self.map.lock().unwrap();
        if m.len() > PRUNE_ABOVE {
            m.retain(|_, w| now < w.start + l.window);
        }
        let w = m.entry(k.clone()).or_insert(Window {
            start: now,
            fails: 0,
        });
        if now >= w.start + l.window {
            *w = Window {
                start: now,
                fails: 0,
            };
        }
        w.fails = w.fails.saturating_add(1);
    }
}

/// Why a share-password attempt is not even checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Throttled {
    /// Until the fuller window ends (rounded up to whole seconds by the HTTP layer).
    pub retry_after: Duration,
}

#[derive(Debug)]
pub struct ShareGuard {
    by_ip: Counter<IpAddr>,
    by_key: Counter<ShareKey>,
}

impl ShareGuard {
    pub fn new(rules: &ShareRules) -> ShareGuard {
        ShareGuard {
            by_ip: Counter::new(rules.pw_per_ip),
            by_key: Counter::new(rules.pw_per_key),
        }
    }

    /// May `ip` try a password on share `key` now?
    pub fn check(&self, ip: IpAddr, key: &ShareKey, now: Instant) -> Result<(), Throttled> {
        let wait = [self.by_ip.blocked(&ip, now), self.by_key.blocked(key, now)]
            .into_iter()
            .flatten()
            .max();
        match wait {
            Some(retry_after) => Err(Throttled { retry_after }),
            None => Ok(()),
        }
    }

    /// A wrong password from `ip` on `key`.
    pub fn fail(&self, ip: IpAddr, key: &ShareKey, now: Instant) {
        self.by_ip.fail(&ip, now);
        self.by_key.fail(key, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(ip: (u32, u64), key: (u32, u64)) -> ShareRules {
        let l = |(n, s): (u32, u64)| {
            Some(FailLimit {
                max_failures: n,
                window: Duration::from_secs(s),
            })
        };
        ShareRules {
            pw_per_ip: l(ip),
            pw_per_key: l(key),
            ..ShareRules::default()
        }
    }

    #[test]
    fn share_guard_limits_per_ip_and_per_key() {
        let g = ShareGuard::new(&rules((3, 60), (5, 60)));
        let (a, b, c): (IpAddr, IpAddr, IpAddr) = (
            "10.0.0.1".parse().unwrap(),
            "10.0.0.2".parse().unwrap(),
            "10.0.0.3".parse().unwrap(),
        );
        let (k1, k2) = (
            ShareKey::new("k1k1k1k1k1k1").unwrap(),
            ShareKey::new("k2k2k2k2k2k2").unwrap(),
        );
        let t0 = Instant::now();
        for _ in 0..3 {
            assert!(g.check(a, &k1, t0).is_ok());
            g.fail(a, &k1, t0);
        }
        // the IP is out of tries, on every share; another IP is not
        let e = g.check(a, &k2, t0).unwrap_err();
        assert_eq!(e.retry_after, Duration::from_secs(60));
        assert!(g.check(b, &k1, t0).is_ok());
        // two more on k1 from b: the share itself is now closed to everyone, c included
        g.fail(b, &k1, t0);
        g.fail(b, &k1, t0);
        assert!(g.check(c, &k1, t0).is_err());
        assert!(g.check(c, &k2, t0).is_ok());
        // the windows end
        let later = t0 + Duration::from_secs(61);
        assert!(g.check(a, &k1, later).is_ok());
        g.fail(a, &k1, later);
        assert!(g.check(a, &k1, later).is_ok(), "a new window starts at 1");
    }

    #[test]
    fn share_guard_off_never_blocks() {
        let r = ShareRules {
            pw_per_ip: None,
            pw_per_key: None,
            ..ShareRules::default()
        };
        let g = ShareGuard::new(&r);
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        let k = ShareKey::new("abcdefghijkl").unwrap();
        let t = Instant::now();
        for _ in 0..100 {
            g.fail(ip, &k, t);
        }
        assert!(g.check(ip, &k, t).is_ok());
    }

    #[test]
    fn share_guard_prunes_finished_windows() {
        let g = ShareGuard::new(&rules((3, 1), (1000, 1)));
        let k = ShareKey::new("abcdefghijkl").unwrap();
        let t0 = Instant::now();
        for i in 0..(PRUNE_ABOVE as u32 + 10) {
            g.fail(IpAddr::from(i.to_be_bytes()), &k, t0);
        }
        let later = t0 + Duration::from_secs(2);
        g.fail("10.9.9.9".parse().unwrap(), &k, later);
        assert!(g.by_ip.map.lock().unwrap().len() <= 2);
    }
}
