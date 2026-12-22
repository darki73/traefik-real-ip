//! IP networks and peer addresses.

use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

/// An IP network in CIDR notation, e.g. `173.245.48.0/20` or `2400:cb00::/32`.
///
/// A bare address is accepted as a single-host network (`/32` or `/128`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Network {
    addr: IpAddr,
    prefix: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkError {
    Address(String),
    Prefix(String),
    HostBitsSet(String),
}

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Address(s) => write!(f, "{s:?} is not an IP address or network"),
            Self::Prefix(s) => write!(f, "{s:?} has an invalid prefix length"),
            Self::HostBitsSet(s) => {
                write!(f, "{s:?} has host bits set; write the network address")
            }
        }
    }
}

impl std::error::Error for NetworkError {}

impl Network {
    pub fn is_ipv4(&self) -> bool {
        self.addr.is_ipv4()
    }

    /// The prefix length: 0-32 for IPv4, 0-128 for IPv6.
    pub fn prefix(&self) -> u8 {
        self.prefix
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = normalize(ip);
        self.addr.is_ipv4() == ip.is_ipv4()
            && bits(self.addr) & mask(self.prefix) == bits(ip) & mask(self.prefix)
    }
}

impl FromStr for Network {
    type Err = NetworkError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let text = s.trim();
        let (addr_text, prefix_text) = match text.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (text, None),
        };
        let addr = IpAddr::from_str(addr_text).map_err(|_| NetworkError::Address(s.to_owned()))?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix_text {
            None => max,
            Some(p) => p
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| NetworkError::Prefix(s.to_owned()))?,
        };
        let network = match addr {
            IpAddr::V6(v6) if prefix >= 96 => match v6.to_ipv4_mapped() {
                Some(v4) => Self {
                    addr: IpAddr::V4(v4),
                    prefix: prefix - 96,
                },
                None => Self { addr, prefix },
            },
            _ => Self { addr, prefix },
        };
        if bits(network.addr) & !mask(network.prefix) != 0 {
            return Err(NetworkError::HostBitsSet(s.to_owned()));
        }
        Ok(network)
    }
}

impl fmt::Display for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.prefix)
    }
}

/// Parses the peer address the host reports, e.g. `1.2.3.4:5678`, `[2001:db8::1]:443`
/// or a bare address. IPv6 zones (`%eth0`) are dropped.
pub fn parse_peer(addr: &str) -> Option<IpAddr> {
    let addr = addr.trim();
    if let Ok(ip) = IpAddr::from_str(addr) {
        return Some(normalize(ip));
    }
    let host = if let Some(rest) = addr.strip_prefix('[') {
        rest.split_once(']')?.0
    } else {
        let (host, port) = addr.rsplit_once(':')?;
        port.parse::<u16>().ok()?;
        host
    };
    let host = host.split_once('%').map_or(host, |(h, _)| h);
    IpAddr::from_str(host).ok().map(normalize)
}

/// Parses a client address taken from a header: a single IP, optionally an IPv6 in brackets.
pub fn parse_client(value: &str) -> Option<IpAddr> {
    let value = value.trim();
    let value = value
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .unwrap_or(value);
    IpAddr::from_str(value).ok().map(normalize)
}

/// IPv4-mapped IPv6 addresses (`::ffff:1.2.3.4`) are treated as the IPv4 address.
fn normalize(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

fn mask(prefix: u8) -> u128 {
    if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - u32::from(prefix))
    }
}

/// The address as a 128-bit value; IPv4 occupies the top 32 bits so one mask serves both.
fn bits(ip: IpAddr) -> u128 {
    match ip {
        IpAddr::V4(v4) => u128::from(u32::from(v4)) << 96,
        IpAddr::V6(v6) => u128::from(v6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn net(s: &str) -> Network {
        s.parse().unwrap()
    }

    #[test]
    fn ipv4_network_contains() {
        let n = net("173.245.48.0/20");
        assert!(n.contains(ip("173.245.48.1")));
        assert!(n.contains(ip("173.245.63.255")));
        assert!(!n.contains(ip("173.245.64.0")));
        assert!(!n.contains(ip("2400:cb00::1")));
    }

    #[test]
    fn ipv6_network_contains() {
        let n = net("2400:cb00::/32");
        assert!(n.contains(ip("2400:cb00:1::1")));
        assert!(!n.contains(ip("2400:cb01::1")));
        assert!(!n.contains(ip("10.0.0.1")));
    }

    #[test]
    fn mapped_ipv4_matches_ipv4_network() {
        assert!(net("10.0.0.0/8").contains(ip("::ffff:10.1.2.3")));
        assert!(net("::ffff:10.0.0.0/104").contains(ip("10.1.2.3")));
    }

    #[test]
    fn bare_address_is_a_single_host() {
        let n = net("192.0.2.7");
        assert!(n.contains(ip("192.0.2.7")));
        assert!(!n.contains(ip("192.0.2.8")));
        assert_eq!(n.to_string(), "192.0.2.7/32");
    }

    #[test]
    fn zero_prefix_contains_its_whole_family() {
        assert!(net("0.0.0.0/0").contains(ip("203.0.113.1")));
        assert!(!net("0.0.0.0/0").contains(ip("2001:db8::1")));
        assert!(net("::/0").contains(ip("2001:db8::1")));
    }

    #[test]
    fn rejects_bad_networks() {
        assert!(matches!(
            "nope".parse::<Network>(),
            Err(NetworkError::Address(_))
        ));
        assert!(matches!(
            "10.0.0.0/33".parse::<Network>(),
            Err(NetworkError::Prefix(_))
        ));
        assert!(matches!(
            "::/129".parse::<Network>(),
            Err(NetworkError::Prefix(_))
        ));
        assert!(matches!(
            "10.0.0.0/x".parse::<Network>(),
            Err(NetworkError::Prefix(_))
        ));
        assert!(matches!(
            "10.0.0.1/8".parse::<Network>(),
            Err(NetworkError::HostBitsSet(_))
        ));
    }

    #[test]
    fn parses_peer_addresses() {
        assert_eq!(parse_peer("1.2.3.4:5678"), Some(ip("1.2.3.4")));
        assert_eq!(parse_peer("[2001:db8::1]:443"), Some(ip("2001:db8::1")));
        assert_eq!(parse_peer("[fe80::1%eth0]:443"), Some(ip("fe80::1")));
        assert_eq!(parse_peer("[::ffff:10.0.0.1]:80"), Some(ip("10.0.0.1")));
        assert_eq!(parse_peer("1.2.3.4"), Some(ip("1.2.3.4")));
        assert_eq!(parse_peer("2001:db8::1"), Some(ip("2001:db8::1")));
        assert_eq!(parse_peer("1.2.3.4:notaport"), None);
        assert_eq!(parse_peer(""), None);
        assert_eq!(parse_peer("host.example:80"), None);
    }

    #[test]
    fn parses_client_values() {
        assert_eq!(parse_client(" 198.51.100.9 "), Some(ip("198.51.100.9")));
        assert_eq!(parse_client("[2001:db8::9]"), Some(ip("2001:db8::9")));
        assert_eq!(parse_client("2001:db8::9"), Some(ip("2001:db8::9")));
        assert_eq!(parse_client("198.51.100.9, 10.0.0.1"), None);
        assert_eq!(parse_client("198.51.100.9:1234"), None);
        assert_eq!(parse_client(""), None);
    }
}
