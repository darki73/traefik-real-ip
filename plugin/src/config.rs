//! Plugin configuration: the JSON Traefik passes from the middleware definition.
//!
//! ```yaml
//! plugin:
//!   real-ip:
//!     trustedProxies: ["173.245.48.0/20", "2400:cb00::/32"]
//!     clientIpHeader: CF-Connecting-IP   # default
//!     realIpHeader: X-Real-Ip            # default
//!     stripUntrusted: true               # default
//!     forwardedFor: true                 # default
//! ```

use std::fmt;

use serde::Deserialize;
use serde::de::{self, Deserializer};

use crate::domain::{Network, Policy};

pub const DEFAULT_CLIENT_HEADER: &str = "CF-Connecting-IP";
pub const DEFAULT_REAL_IP_HEADER: &str = "X-Real-Ip";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    Json(String),
    NoTrustedProxies,
    Network(String),
    HeaderName { field: &'static str, value: String },
    SameHeader(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(e) => write!(f, "invalid configuration: {e}"),
            Self::NoTrustedProxies => write!(f, "trustedProxies must list at least one network"),
            Self::Network(e) => write!(f, "trustedProxies: {e}"),
            Self::HeaderName { field, value } => {
                write!(f, "{field}: {value:?} is not a valid header name")
            }
            Self::SameHeader(h) => {
                write!(
                    f,
                    "clientIpHeader and realIpHeader must differ (both {h:?})"
                )
            }
        }
    }
}

impl std::error::Error for ConfigError {}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Raw {
    #[serde(default, deserialize_with = "list")]
    trusted_proxies: Vec<String>,
    #[serde(default)]
    client_ip_header: Option<String>,
    #[serde(default)]
    real_ip_header: Option<String>,
    #[serde(default, deserialize_with = "flag")]
    strip_untrusted: Option<bool>,
    #[serde(default, deserialize_with = "flag")]
    forwarded_for: Option<bool>,
}

/// Parses the configuration. An empty document is rejected because `trustedProxies`
/// is required.
pub fn parse(json: &[u8]) -> Result<Policy, ConfigError> {
    let text = std::str::from_utf8(json).map_err(|e| ConfigError::Json(e.to_string()))?;
    let raw: Raw = if text.trim().is_empty() {
        return Err(ConfigError::NoTrustedProxies);
    } else {
        serde_json::from_str(text).map_err(|e| ConfigError::Json(e.to_string()))?
    };

    let trusted = raw
        .trusted_proxies
        .iter()
        .map(|s| {
            s.parse::<Network>()
                .map_err(|e| ConfigError::Network(e.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if trusted.is_empty() {
        return Err(ConfigError::NoTrustedProxies);
    }

    let client_header = header(
        "clientIpHeader",
        raw.client_ip_header,
        DEFAULT_CLIENT_HEADER,
    )?;
    let real_ip_header = header("realIpHeader", raw.real_ip_header, DEFAULT_REAL_IP_HEADER)?;
    if client_header.eq_ignore_ascii_case(&real_ip_header) {
        return Err(ConfigError::SameHeader(client_header));
    }

    Ok(Policy::new(
        trusted,
        client_header,
        real_ip_header,
        raw.strip_untrusted.unwrap_or(true),
        raw.forwarded_for.unwrap_or(true),
    ))
}

fn header(
    field: &'static str,
    value: Option<String>,
    default: &str,
) -> Result<String, ConfigError> {
    let value = value.map_or_else(|| default.to_owned(), |v| v.trim().to_owned());
    // RFC 9110 token characters.
    let valid = !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
    if valid {
        Ok(value)
    } else {
        Err(ConfigError::HeaderName { field, value })
    }
}

/// A list, either as a JSON array or as one comma-separated string (how Traefik
/// passes lists from labels and some providers).
fn list<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Many(Vec<String>),
        One(String),
    }
    Ok(match Either::deserialize(d)? {
        Either::Many(v) => v,
        Either::One(s) => s
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
    })
}

/// A boolean, either as JSON `true`/`false` or as the strings `"true"`/`"false"`.
fn flag<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Bool(bool),
        Text(String),
    }
    match Either::deserialize(d)? {
        Either::Bool(b) => Ok(Some(b)),
        Either::Text(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" => Ok(Some(true)),
            "false" => Ok(Some(false)),
            other => Err(de::Error::custom(format!(
                "expected true or false, got {other:?}"
            ))),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_config_uses_defaults() {
        let p = parse(br#"{"trustedProxies":["173.245.48.0/20"]}"#).unwrap();
        assert!(p.forwarded_for());
        assert_eq!(p.client_header(), DEFAULT_CLIENT_HEADER);
        assert_eq!(p.real_ip_header(), DEFAULT_REAL_IP_HEADER);
        assert!(p.is_trusted("173.245.48.1".parse().unwrap()));
    }

    #[test]
    fn full_config() {
        let p = parse(
            br#"{"trustedProxies":["10.0.0.0/8","2400:cb00::/32"],"clientIpHeader":"True-Client-IP",
                "realIpHeader":"X-Client-Ip","stripUntrusted":false}"#,
        )
        .unwrap();
        assert_eq!(p.client_header(), "True-Client-IP");
        assert_eq!(p.real_ip_header(), "X-Client-Ip");
        assert!(p.is_trusted("2400:cb00::1".parse().unwrap()));
    }

    #[test]
    fn list_and_flag_as_strings() {
        let p =
            parse(br#"{"trustedProxies":"10.0.0.0/8, 192.168.0.0/16","stripUntrusted":"false"}"#)
                .unwrap();
        assert!(p.is_trusted("192.168.1.1".parse().unwrap()));
        assert!(matches!(
            p.decide("203.0.113.1:1", &[]),
            crate::domain::Decision::Untrusted { strip: false, .. }
        ));
    }

    #[test]
    fn rejects_missing_or_empty_trusted_proxies() {
        assert_eq!(parse(b""), Err(ConfigError::NoTrustedProxies));
        assert_eq!(parse(b"{}"), Err(ConfigError::NoTrustedProxies));
        assert_eq!(
            parse(br#"{"trustedProxies":[]}"#),
            Err(ConfigError::NoTrustedProxies)
        );
        assert_eq!(
            parse(br#"{"trustedProxies":" , "}"#),
            Err(ConfigError::NoTrustedProxies)
        );
    }

    #[test]
    fn rejects_bad_networks() {
        assert!(matches!(
            parse(br#"{"trustedProxies":["10.0.0.0/33"]}"#),
            Err(ConfigError::Network(_))
        ));
    }

    #[test]
    fn rejects_unknown_fields() {
        assert!(matches!(
            parse(br#"{"trustedProxies":["10.0.0.0/8"],"trustedIPs":["1.1.1.1"]}"#),
            Err(ConfigError::Json(_))
        ));
    }

    #[test]
    fn rejects_bad_header_names() {
        assert!(matches!(
            parse(br#"{"trustedProxies":["10.0.0.0/8"],"clientIpHeader":"Bad Header"}"#),
            Err(ConfigError::HeaderName {
                field: "clientIpHeader",
                ..
            })
        ));
        assert!(matches!(
            parse(br#"{"trustedProxies":["10.0.0.0/8"],"realIpHeader":""}"#),
            Err(ConfigError::HeaderName {
                field: "realIpHeader",
                ..
            })
        ));
    }

    #[test]
    fn rejects_same_header_twice() {
        assert!(matches!(
            parse(br#"{"trustedProxies":["10.0.0.0/8"],"clientIpHeader":"x-real-ip"}"#),
            Err(ConfigError::SameHeader(_))
        ));
    }

    #[test]
    fn rejects_bad_flag() {
        assert!(matches!(
            parse(br#"{"trustedProxies":["10.0.0.0/8"],"stripUntrusted":"yes"}"#),
            Err(ConfigError::Json(_))
        ));
    }
}
