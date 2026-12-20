//! The client's real IP behind reverse proxies.
//!
//! upstream's `rproxy: N` takes the Nth entry of `X-Forwarded-For`; a typical config runs `rproxy: 1`, the
//! **left-most** entry — which is whatever the client sent, so a client could pick its own IP
//! (dodging bans, or getting someone else banned). Here the chain is walked from the right:
//! entries appended by trusted proxies are skipped, and the first untrusted hop is the client.
//! The header is only read at all when the TCP peer is a trusted proxy.
//!
//! A header from a peer *not* in `xff-src` is ignored, so the IP is that peer's — and when the
//! peer is a misconfigured proxy, every client behind it shares that one IP. That case is kept
//! visible as [`IpSource::UntrustedForward`] (upstream's `bad_xff`), so features that tell
//! clients apart by IP (unpost, `?ups`) can refuse instead of mixing clients up.

use std::net::IpAddr;

use fp_config::global::{TrustedProxies, canonical_ip};

/// How [`ClientIp::ip`] was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpSource {
    /// No forwarding header: the TCP peer is the client.
    Direct,
    /// The header came from a trusted proxy and its chain was walked.
    Proxied,
    /// A forwarding header from a peer not in `xff-src`: ignored, so the IP is the peer's and
    /// possibly shared by many clients (a reverse proxy missing from `xff-src`).
    UntrustedForward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp {
    pub ip: IpAddr,
    pub source: IpSource,
}

impl ClientIp {
    /// The IP cannot tell clients apart (upstream's `bad_xff`).
    pub fn is_ambiguous(&self) -> bool {
        self.source == IpSource::UntrustedForward
    }
}

/// The client's IP and how it was derived.
pub fn resolve(peer: IpAddr, forwarded_for: Option<&str>, trusted: &TrustedProxies) -> ClientIp {
    let peer = canonical_ip(peer);
    let source = match forwarded_for {
        None => IpSource::Direct,
        Some(_) if trusted.contains(peer) => IpSource::Proxied,
        Some(_) => IpSource::UntrustedForward,
    };
    let ip = match (source, forwarded_for) {
        (IpSource::Proxied, Some(xff)) => walk(peer, xff, trusted),
        _ => peer,
    };
    ClientIp { ip, source }
}

/// Just the IP of [`resolve`].
pub fn client_ip(peer: IpAddr, forwarded_for: Option<&str>, trusted: &TrustedProxies) -> IpAddr {
    resolve(peer, forwarded_for, trusted).ip
}

/// The right-to-left walk over a chain received from the trusted `peer`.
fn walk(peer: IpAddr, xff: &str, trusted: &TrustedProxies) -> IpAddr {
    let mut last_trusted = peer;
    for hop in xff.rsplit(',') {
        let Some(ip) = parse_hop(hop.trim()) else {
            // Garbage written by (or before) a hop we trust: stop at what we can vouch for.
            return last_trusted;
        };
        if !trusted.contains(ip) {
            return ip;
        }
        last_trusted = ip;
    }
    last_trusted
}

/// `1.2.3.4`, `1.2.3.4:5678`, `::1`, `[::1]:5678`.
fn parse_hop(s: &str) -> Option<IpAddr> {
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Some(canonical_ip(ip));
    }
    if let Some(rest) = s.strip_prefix('[') {
        return rest.split(']').next()?.parse().ok().map(canonical_ip);
    }
    s.rsplit_once(':')
        .and_then(|(h, _)| h.parse().ok())
        .map(canonical_ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nets(s: &str) -> TrustedProxies {
        TrustedProxies::Nets(s.split(',').map(|n| n.parse().unwrap()).collect())
    }

    #[test]
    fn source_tells_direct_proxied_and_untrusted_apart() {
        let t = nets("10.0.0.1/32");
        let (proxy, other) = ("10.0.0.1".parse().unwrap(), "8.8.8.8".parse().unwrap());
        assert_eq!(resolve(other, None, &t).source, IpSource::Direct);
        assert_eq!(resolve(proxy, None, &t).source, IpSource::Direct);
        let p = resolve(proxy, Some("9.9.9.9"), &t);
        assert_eq!(
            (p.ip.to_string(), p.source),
            ("9.9.9.9".into(), IpSource::Proxied)
        );
        let u = resolve(other, Some("9.9.9.9"), &t);
        assert_eq!(
            (u.ip.to_string(), u.source),
            ("8.8.8.8".into(), IpSource::UntrustedForward)
        );
        assert!(u.is_ambiguous() && !p.is_ambiguous());
    }

    #[test]
    fn untrusted_peer_header_is_ignored() {
        let t = nets("10.0.0.1/32");
        assert_eq!(
            client_ip("8.8.8.8".parse().unwrap(), Some("1.1.1.1"), &t).to_string(),
            "8.8.8.8"
        );
    }

    #[test]
    fn forged_left_entries_are_ignored() {
        let t = nets("10.0.0.1/32");
        // The client sent "X-Forwarded-For: 1.1.1.1"; nginx appended the real 9.9.9.9.
        let ip = client_ip("10.0.0.1".parse().unwrap(), Some("1.1.1.1, 9.9.9.9"), &t);
        assert_eq!(ip.to_string(), "9.9.9.9");
    }

    #[test]
    fn chains_of_trusted_proxies_and_garbage() {
        let t = nets("10.0.0.0/24");
        let peer = "10.0.0.1".parse().unwrap();
        assert_eq!(
            client_ip(peer, Some("9.9.9.9, 10.0.0.2"), &t).to_string(),
            "9.9.9.9"
        );
        assert_eq!(
            client_ip(peer, Some("10.0.0.3"), &t).to_string(),
            "10.0.0.3"
        );
        assert_eq!(
            client_ip(peer, Some("evil, 10.0.0.2"), &t).to_string(),
            "10.0.0.2"
        );
        assert_eq!(
            client_ip(peer, Some("[2001:db8::1]:443"), &t).to_string(),
            "2001:db8::1"
        );
        assert_eq!(
            client_ip(peer, Some("::ffff:9.9.9.9"), &t).to_string(),
            "9.9.9.9"
        );
    }
}
