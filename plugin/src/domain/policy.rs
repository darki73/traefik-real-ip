//! Decides which address is the client's and how the request headers change.

use std::net::IpAddr;

use super::network::{Network, parse_client, parse_peer};

/// What to do with one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// The peer is a trusted proxy and named the client: write it to the real-IP header.
    SetClient { client: IpAddr },
    /// The peer is a trusted proxy but sent no usable client address; the request
    /// passes unchanged and the real-IP header keeps the peer address.
    TrustedWithoutClient { peer: IpAddr, reason: MissingClient },
    /// The peer is not trusted: the client header it may have sent is removed so no
    /// later handler can mistake it for a proxy's statement.
    Untrusted { peer: IpAddr, strip: bool },
    /// The host reported a peer address that could not be parsed.
    UnknownPeer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingClient {
    Absent,
    Multiple,
    Invalid,
}

/// The configured policy. Built once per plugin instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    trusted: Vec<Network>,
    client_header: String,
    real_ip_header: String,
    strip_untrusted: bool,
    forwarded_for: bool,
}

impl Policy {
    /// `trusted` must not be empty; the configuration layer enforces it.
    pub fn new(
        trusted: Vec<Network>,
        client_header: String,
        real_ip_header: String,
        strip_untrusted: bool,
        forwarded_for: bool,
    ) -> Self {
        Self {
            trusted,
            client_header,
            real_ip_header,
            strip_untrusted,
            forwarded_for,
        }
    }

    /// Whether `X-Forwarded-For` is replaced with the client address for trusted peers.
    pub fn forwarded_for(&self) -> bool {
        self.forwarded_for
    }

    pub fn client_header(&self) -> &str {
        &self.client_header
    }

    pub fn real_ip_header(&self) -> &str {
        &self.real_ip_header
    }

    pub fn is_trusted(&self, ip: IpAddr) -> bool {
        self.trusted.iter().any(|n| n.contains(ip))
    }

    /// `peer` is the connection's remote address as the host reports it; `client_values`
    /// are all values of the client header.
    pub fn decide(&self, peer: &str, client_values: &[String]) -> Decision {
        let Some(peer) = parse_peer(peer) else {
            return Decision::UnknownPeer;
        };
        if !self.is_trusted(peer) {
            return Decision::Untrusted {
                peer,
                strip: self.strip_untrusted,
            };
        }
        match client_values {
            [] => Decision::TrustedWithoutClient {
                peer,
                reason: MissingClient::Absent,
            },
            [value] => match parse_client(value) {
                Some(client) => Decision::SetClient { client },
                None => Decision::TrustedWithoutClient {
                    peer,
                    reason: MissingClient::Invalid,
                },
            },
            _ => Decision::TrustedWithoutClient {
                peer,
                reason: MissingClient::Multiple,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(strip: bool) -> Policy {
        Policy::new(
            vec![
                "173.245.48.0/20".parse().unwrap(),
                "2400:cb00::/32".parse().unwrap(),
            ],
            "Cf-Connecting-Ip".into(),
            "X-Real-Ip".into(),
            strip,
            true,
        )
    }

    fn values(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn trusted_peer_with_client_sets_it() {
        let d = policy(true).decide("173.245.48.10:443", &values(&["198.51.100.7"]));
        assert_eq!(
            d,
            Decision::SetClient {
                client: ip("198.51.100.7")
            }
        );
    }

    #[test]
    fn trusted_ipv6_peer_with_ipv6_client() {
        let d = policy(true).decide("[2400:cb00::5]:443", &values(&["2001:db8::7"]));
        assert_eq!(
            d,
            Decision::SetClient {
                client: ip("2001:db8::7")
            }
        );
    }

    #[test]
    fn trusted_peer_without_client_passes_unchanged() {
        let d = policy(true).decide("173.245.48.10:443", &[]);
        assert_eq!(
            d,
            Decision::TrustedWithoutClient {
                peer: ip("173.245.48.10"),
                reason: MissingClient::Absent
            }
        );
    }

    #[test]
    fn trusted_peer_with_garbage_client_passes_unchanged() {
        let d = policy(true).decide("173.245.48.10:443", &values(&["1.2.3.4, 5.6.7.8"]));
        assert!(matches!(
            d,
            Decision::TrustedWithoutClient {
                reason: MissingClient::Invalid,
                ..
            }
        ));
    }

    #[test]
    fn trusted_peer_with_repeated_client_header_is_not_believed() {
        let d = policy(true).decide("173.245.48.10:443", &values(&["1.2.3.4", "5.6.7.8"]));
        assert!(matches!(
            d,
            Decision::TrustedWithoutClient {
                reason: MissingClient::Multiple,
                ..
            }
        ));
    }

    #[test]
    fn untrusted_peer_is_stripped() {
        let d = policy(true).decide("203.0.113.9:51000", &values(&["198.51.100.7"]));
        assert_eq!(
            d,
            Decision::Untrusted {
                peer: ip("203.0.113.9"),
                strip: true
            }
        );
    }

    #[test]
    fn untrusted_peer_kept_when_stripping_is_off() {
        let d = policy(false).decide("203.0.113.9:51000", &values(&["198.51.100.7"]));
        assert_eq!(
            d,
            Decision::Untrusted {
                peer: ip("203.0.113.9"),
                strip: false
            }
        );
    }

    #[test]
    fn unparseable_peer_is_reported() {
        assert_eq!(policy(true).decide("garbage", &[]), Decision::UnknownPeer);
    }
}
