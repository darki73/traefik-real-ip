//! Applies the policy's decision to a request.

use crate::domain::{Decision, MissingClient, Policy};
use crate::ports::{Level, Log, Request};

pub const FORWARDED_FOR: &str = "X-Forwarded-For";

pub fn handle(policy: &Policy, request: &mut impl Request, log: &impl Log) -> Decision {
    let peer = request.source_addr();
    let values = request.header_values(policy.client_header());
    let decision = policy.decide(&peer, &values);

    match &decision {
        Decision::SetClient { client } => {
            let client = client.to_string();
            request.set_header(policy.real_ip_header(), &client);
            if policy.forwarded_for() {
                // The host appends the peer when it forwards the request.
                request.set_header(FORWARDED_FOR, &client);
            }
        }
        Decision::TrustedWithoutClient { peer, reason } => {
            if log.enabled(Level::Debug) {
                let why = match reason {
                    MissingClient::Absent => "is missing",
                    MissingClient::Multiple => "appears more than once",
                    MissingClient::Invalid => "is not a single IP address",
                };
                log.log(
                    Level::Debug,
                    &format!(
                        "trusted peer {peer}: {} {why}; request left unchanged",
                        policy.client_header()
                    ),
                );
            }
        }
        Decision::Untrusted { strip, .. } => {
            if *strip && !values.is_empty() {
                request.remove_header(policy.client_header());
            }
        }
        Decision::UnknownPeer => {
            if !values.is_empty() {
                request.remove_header(policy.client_header());
            }
            if log.enabled(Level::Warn) {
                log.log(
                    Level::Warn,
                    &format!(
                        "unparseable peer address {peer:?}; {} removed",
                        policy.client_header()
                    ),
                );
            }
        }
    }
    decision
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::*;
    use crate::config;

    #[derive(Default)]
    struct FakeRequest {
        peer: String,
        headers: BTreeMap<String, Vec<String>>,
    }

    impl FakeRequest {
        fn new(peer: &str, headers: &[(&str, &str)]) -> Self {
            let mut r = Self {
                peer: peer.into(),
                ..Self::default()
            };
            for (k, v) in headers {
                r.headers
                    .entry(k.to_ascii_lowercase())
                    .or_default()
                    .push((*v).into());
            }
            r
        }

        fn get(&self, name: &str) -> Option<&Vec<String>> {
            self.headers.get(&name.to_ascii_lowercase())
        }
    }

    impl Request for FakeRequest {
        fn source_addr(&self) -> String {
            self.peer.clone()
        }
        fn header_values(&self, name: &str) -> Vec<String> {
            self.get(name).cloned().unwrap_or_default()
        }
        fn set_header(&mut self, name: &str, value: &str) {
            self.headers
                .insert(name.to_ascii_lowercase(), vec![value.into()]);
        }
        fn remove_header(&mut self, name: &str) {
            self.headers.remove(&name.to_ascii_lowercase());
        }
    }

    #[derive(Default)]
    struct FakeLog(RefCell<Vec<(Level, String)>>);

    impl Log for FakeLog {
        fn enabled(&self, _: Level) -> bool {
            true
        }
        fn log(&self, level: Level, message: &str) {
            self.0.borrow_mut().push((level, message.into()));
        }
    }

    fn policy() -> Policy {
        config::parse(br#"{"trustedProxies":["173.245.48.0/20"]}"#).unwrap()
    }

    #[test]
    fn trusted_peer_sets_real_ip_from_client_header() {
        let mut r = FakeRequest::new(
            "173.245.48.10:443",
            &[
                ("CF-Connecting-IP", "198.51.100.7"),
                ("X-Real-Ip", "173.245.48.10"),
            ],
        );
        handle(&policy(), &mut r, &FakeLog::default());
        assert_eq!(
            r.get("x-real-ip").unwrap(),
            &vec!["198.51.100.7".to_string()]
        );
        assert_eq!(
            r.get("cf-connecting-ip").unwrap(),
            &vec!["198.51.100.7".to_string()]
        );
    }

    #[test]
    fn trusted_peer_replaces_forwarded_for() {
        let mut r = FakeRequest::new(
            "173.245.48.10:443",
            &[
                ("CF-Connecting-IP", "198.51.100.7"),
                ("X-Forwarded-For", "9.9.9.9, 198.51.100.7"),
            ],
        );
        handle(&policy(), &mut r, &FakeLog::default());
        assert_eq!(
            r.get("x-forwarded-for").unwrap(),
            &vec!["198.51.100.7".to_string()]
        );
    }

    #[test]
    fn forwarded_for_left_alone_when_disabled() {
        let p = config::parse(br#"{"trustedProxies":["173.245.48.0/20"],"forwardedFor":false}"#)
            .unwrap();
        let mut r = FakeRequest::new(
            "173.245.48.10:443",
            &[
                ("CF-Connecting-IP", "198.51.100.7"),
                ("X-Forwarded-For", "9.9.9.9, 198.51.100.7"),
            ],
        );
        handle(&p, &mut r, &FakeLog::default());
        assert_eq!(
            r.get("x-forwarded-for").unwrap(),
            &vec!["9.9.9.9, 198.51.100.7".to_string()]
        );
    }

    #[test]
    fn untrusted_peer_cannot_inject_client_header() {
        let mut r = FakeRequest::new(
            "203.0.113.9:51000",
            &[
                ("CF-Connecting-IP", "6.6.6.6"),
                ("X-Real-Ip", "203.0.113.9"),
            ],
        );
        handle(&policy(), &mut r, &FakeLog::default());
        assert!(r.get("cf-connecting-ip").is_none());
        assert_eq!(
            r.get("x-real-ip").unwrap(),
            &vec!["203.0.113.9".to_string()]
        );
    }

    #[test]
    fn trusted_peer_without_client_header_is_logged_and_unchanged() {
        let mut r = FakeRequest::new("173.245.48.10:443", &[("X-Real-Ip", "173.245.48.10")]);
        let log = FakeLog::default();
        handle(&policy(), &mut r, &log);
        assert_eq!(
            r.get("x-real-ip").unwrap(),
            &vec!["173.245.48.10".to_string()]
        );
        let logged = log.0.borrow();
        assert_eq!(logged.len(), 1);
        assert_eq!(logged[0].0, Level::Debug);
    }

    #[test]
    fn unknown_peer_strips_client_header_and_warns() {
        let mut r = FakeRequest::new("garbage", &[("CF-Connecting-IP", "6.6.6.6")]);
        let log = FakeLog::default();
        handle(&policy(), &mut r, &log);
        assert!(r.get("cf-connecting-ip").is_none());
        assert_eq!(log.0.borrow()[0].0, Level::Warn);
    }
}
