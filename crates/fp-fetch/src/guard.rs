//! The one way out for the download tools: a small proxy inside the server that connects them
//! only to addresses on the public internet.
//!
//! A link is someone else's text. Without this, `http://192.168.1.1/…`, a name that resolves to
//! `127.0.0.1`, or a public page that redirects to either would make the server fetch from its
//! own network and hand over the answer. Checking the link beforehand is not enough (redirects,
//! and names that change their address), so the tools are told to tunnel every connection through
//! here, where the address is looked up once, checked, and used. Where the kernel has Landlock,
//! they cannot connect anywhere else (`fp_sandbox::net_command`).

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use ipnet::IpNet;
use subtle::ConstantTimeEq as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

const HEAD_MAX: usize = 8 << 10;
const CONNECT: Duration = Duration::from_secs(20);

/// Where downloads may go.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    /// Every address, the server's own included.
    pub any: bool,
    /// Networks allowed besides the public internet.
    pub also: Vec<IpNet>,
}

impl Policy {
    pub fn allows(&self, ip: IpAddr) -> bool {
        let ip = match ip {
            IpAddr::V6(v) => v.to_ipv4_mapped().map_or(ip, IpAddr::V4),
            IpAddr::V4(_) => ip,
        };
        self.any || is_public(ip) || self.also.iter().any(|n| n.contains(&ip))
    }

    /// The addresses of `host` this policy allows. Blocking (asks the resolver).
    pub fn check(&self, host: &str, port: u16) -> Result<(), String> {
        use std::net::ToSocketAddrs as _;
        let found: Vec<SocketAddr> = (host, port)
            .to_socket_addrs()
            .map_err(|_| unknown_host(host))?
            .collect();
        match found.iter().any(|a| self.allows(a.ip())) {
            true => Ok(()),
            false if found.is_empty() => Err(unknown_host(host)),
            false => Err(private_host(host)),
        }
    }
}

fn unknown_host(host: &str) -> String {
    format!("no such server: {host}")
}

fn private_host(host: &str) -> String {
    format!("{host} is on a private network, which downloads may not reach")
}

fn v4_public(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0
        || a >= 240
        // carrier-grade NAT (also what mesh VPNs use), protocol assignments, benchmarking
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b == 18 || b == 19)))
}

fn v6_public(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let v4 = |hi: u16, lo: u16| Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo));
    // addresses that carry an IPv4 one: NAT64 and 6to4
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return v4_public(v4(s[6], s[7]));
    }
    if s[0] == 0x2002 {
        return v4_public(v4(s[1], s[2]));
    }
    // global unicast, without documentation and the protocol block (Teredo among it)
    (s[0] & 0xe000) == 0x2000 && !(s[0] == 0x2001 && (s[1] == 0xdb8 || s[1] < 0x200))
}

/// On the public internet (no private, local, shared or reserved range).
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v4_public(v),
        IpAddr::V6(v) => v6_public(v),
    }
}

/// Why a run's last connection was refused, by the name it signed in with. The tools only say
/// "proxy refused".
type Refusals = Mutex<HashMap<String, String>>;

/// The running proxy.
pub struct Guard {
    port: u16,
    secret: String,
    refused: Arc<Refusals>,
}

impl Guard {
    /// Starts it on a free loopback port. Must be called inside the runtime.
    pub async fn start(policy: Policy) -> io::Result<Guard> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let secret: String = rand::random::<[u8; 24]>()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let refused = Arc::new(Refusals::default());
        let (policy, want, log) = (
            Arc::new(policy),
            Arc::<str>::from(secret.as_str()),
            refused.clone(),
        );
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let (policy, want, log) = (policy.clone(), want.clone(), log.clone());
                tokio::spawn(async move {
                    if let Err(e) = serve(sock, &policy, &want, &log).await {
                        tracing::debug!("download proxy: {e}");
                    }
                });
            }
        });
        Ok(Guard {
            port,
            secret,
            refused,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The password; the user name is the run's own ([`Guard::reason`]).
    pub fn secret(&self) -> &str {
        &self.secret
    }

    /// Takes why `run`'s last refused connection was refused, if one was.
    pub fn reason(&self, run: &str) -> Option<String> {
        self.refused
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(run)
    }
}

/// The run's name from a `Basic` header with the right password.
fn signed_in(header: &str, secret: &str) -> Option<String> {
    let b = base64::engine::general_purpose::STANDARD
        .decode(header.strip_prefix("Basic ")?.trim())
        .ok()?;
    let text = String::from_utf8(b).ok()?;
    let (user, pw) = text.split_once(':')?;
    bool::from(pw.as_bytes().ct_eq(secret.as_bytes())).then(|| user.to_owned())
}

async fn serve(
    mut sock: TcpStream,
    policy: &Policy,
    secret: &str,
    log: &Refusals,
) -> io::Result<()> {
    let head = tokio::time::timeout(CONNECT, read_head(&mut sock))
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
    let mut lines = head.split("\r\n");
    let run = lines.clone().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case("proxy-authorization")
            .then(|| signed_in(v.trim(), secret))?
    });
    let Some(run) = run else {
        return answer(
            &mut sock,
            "407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"downloads\"",
        )
        .await;
    };
    let mut first = lines.next().unwrap_or("").split(' ');
    let (method, target) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    if method != "CONNECT" {
        return answer(&mut sock, "405 Method Not Allowed").await;
    }
    let Some((host, port)) = target
        .rsplit_once(':')
        .and_then(|(h, p)| Some((h.trim_matches(['[', ']']), p.parse::<u16>().ok()?)))
    else {
        return answer(&mut sock, "400 Bad Request").await;
    };
    let found: Vec<SocketAddr> = match tokio::net::lookup_host((host, port)).await {
        Ok(a) => a.collect(),
        Err(_) => Vec::new(),
    };
    let refuse = |why: String| {
        log.lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(run.clone(), why);
    };
    if found.is_empty() {
        refuse(unknown_host(host));
        return answer(&mut sock, "502 Bad Gateway").await;
    }
    let mut last = None;
    for a in found.iter().filter(|a| policy.allows(a.ip())).take(4) {
        match tokio::time::timeout(CONNECT, TcpStream::connect(a)).await {
            Ok(Ok(mut out)) => {
                let _ = out.set_nodelay(true);
                sock.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                    .await?;
                tokio::io::copy_bidirectional_with_sizes(&mut sock, &mut out, 64 << 10, 256 << 10)
                    .await?;
                return Ok(());
            }
            Ok(Err(e)) => last = Some(e.to_string()),
            Err(_) => last = Some("it does not answer".into()),
        }
    }
    match last {
        Some(e) => {
            refuse(format!("cannot connect to {host}: {e}"));
            answer(&mut sock, "502 Bad Gateway").await
        }
        None => {
            tracing::warn!("a download asked for {host}, which is not a public address: refused");
            refuse(private_host(host));
            answer(&mut sock, "403 Forbidden").await
        }
    }
}

async fn read_head(sock: &mut TcpStream) -> io::Result<String> {
    let mut buf = Vec::with_capacity(512);
    while !buf.ends_with(b"\r\n\r\n") {
        // byte by byte: what follows the head belongs to the tunnel
        let b = sock.read_u8().await?;
        buf.push(b);
        if buf.len() > HEAD_MAX {
            return Err(io::Error::other("request too long"));
        }
    }
    String::from_utf8(buf).map_err(io::Error::other)
}

async fn answer(sock: &mut TcpStream, status: &str) -> io::Result<()> {
    sock.write_all(
        format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_public_internet() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.1.1",
            "172.20.0.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "198.18.0.1",
            "::1",
            "::",
            "fe80::1",
            "fd00::1",
            "ff02::1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
            "2001:db8::1",
            "2001::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!Policy::default().allows(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "2606:4700::1111",
            "64:ff9b::808:808",
            "::ffff:8.8.8.8",
        ] {
            assert!(Policy::default().allows(ip.parse().unwrap()), "{ip}");
        }
        let also = Policy {
            also: vec!["192.168.1.0/24".parse().unwrap()],
            ..Policy::default()
        };
        assert!(also.allows("192.168.1.9".parse().unwrap()));
        assert!(!also.allows("192.168.2.9".parse().unwrap()));
    }

    async fn ask(g: &Guard, auth: bool, target: &str) -> String {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, g.port()))
            .await
            .unwrap();
        let cred = base64::engine::general_purpose::STANDARD.encode(format!("t1:{}", g.secret()));
        let a = if auth {
            format!("Proxy-Authorization: Basic {cred}\r\n")
        } else {
            String::new()
        };
        s.write_all(format!("CONNECT {target} HTTP/1.1\r\n{a}\r\n").as_bytes())
            .await
            .unwrap();
        let mut b = vec![0; 200];
        let n = s.read(&mut b).await.unwrap();
        String::from_utf8_lossy(&b[..n]).into_owned()
    }

    #[tokio::test]
    async fn tunnels_only_with_the_secret_and_to_allowed_addresses() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let there = l.local_addr().unwrap();
        tokio::spawn(async move { while l.accept().await.is_ok() {} });
        let g = Guard::start(Policy::default()).await.unwrap();
        assert!(ask(&g, false, "1.1.1.1:80").await.contains("407"));
        assert!(ask(&g, true, &there.to_string()).await.contains("403"));
        assert!(
            ask(&g, true, &format!("localhost:{}", there.port()))
                .await
                .contains("403")
        );
        assert!(g.reason("t1").unwrap().contains("private network"));
        let open = Guard::start(Policy {
            any: true,
            ..Policy::default()
        })
        .await
        .unwrap();
        assert!(ask(&open, true, &there.to_string()).await.contains("200"));
    }
}
