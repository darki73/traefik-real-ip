//! Cloudflare's published proxy ranges: `GET https://api.cloudflare.com/client/v4/ips` (no credentials).

use std::time::Duration;

use serde::Deserialize;

use crate::domain::ranges::ProxyRanges;
use crate::ports::{Fetched, RangeSource, SourceError};
use traefik_real_ip::domain::Network;

pub const DEFAULT_URL: &str = "https://api.cloudflare.com/client/v4/ips";

pub struct Cloudflare {
    http: reqwest::Client,
    url: String,
}

#[derive(Deserialize)]
struct Envelope {
    success: bool,
    #[serde(default)]
    errors: Vec<serde_json::Value>,
    result: Option<Ips>,
}

#[derive(Deserialize)]
struct Ips {
    #[serde(default)]
    ipv4_cidrs: Vec<String>,
    #[serde(default)]
    ipv6_cidrs: Vec<String>,
    #[serde(default)]
    etag: Option<String>,
}

impl Cloudflare {
    pub fn new(url: &str, timeout: Duration) -> Result<Self, SourceError> {
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .user_agent(concat!(
                "traefik-real-ip-operator/",
                env!("CARGO_PKG_VERSION")
            ))
            .build()
            .map_err(|e| SourceError(format!("http client: {e}")))?;
        Ok(Self {
            http,
            url: url.to_string(),
        })
    }
}

/// Parses the API answer.
pub fn parse(body: &[u8]) -> Result<Fetched, SourceError> {
    let env: Envelope =
        serde_json::from_slice(body).map_err(|e| SourceError(format!("unexpected answer: {e}")))?;
    if !env.success {
        return Err(SourceError(format!(
            "the API reported an error: {:?}",
            env.errors
        )));
    }
    let ips = env
        .result
        .ok_or_else(|| SourceError("the answer has no result".into()))?;
    let parse_all = |v: &[String]| {
        v.iter()
            .map(|s| s.parse::<Network>().map_err(|e| SourceError(e.to_string())))
            .collect::<Result<Vec<_>, _>>()
    };
    Ok(Fetched {
        ranges: ProxyRanges {
            ipv4: parse_all(&ips.ipv4_cidrs)?,
            ipv6: parse_all(&ips.ipv6_cidrs)?,
        },
        etag: ips.etag,
    })
}

impl RangeSource for Cloudflare {
    async fn fetch(&self) -> Result<Fetched, SourceError> {
        let resp = self
            .http
            .get(&self.url)
            .send()
            .await
            .map_err(|e| SourceError(format!("{}: {e}", self.url)))?;
        let status = resp.status();
        let body = resp
            .bytes()
            .await
            .map_err(|e| SourceError(format!("{}: {e}", self.url)))?;
        if !status.is_success() {
            return Err(SourceError(format!("{}: HTTP {status}", self.url)));
        }
        parse(&body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_api_answer() {
        let body = br#"{"result":{"ipv4_cidrs":["173.245.48.0/20","103.21.244.0/22"],"ipv6_cidrs":["2400:cb00::/32"],"etag":"38f79d05"},"success":true,"errors":[],"messages":[]}"#;
        let f = parse(body).unwrap();
        assert_eq!(f.ranges.ipv4.len(), 2);
        assert_eq!(f.ranges.ipv6.len(), 1);
        assert_eq!(f.etag.as_deref(), Some("38f79d05"));
    }

    #[test]
    fn api_errors_are_reported() {
        let body = br#"{"result":null,"success":false,"errors":[{"code":10000,"message":"nope"}],"messages":[]}"#;
        assert!(parse(body).unwrap_err().0.contains("nope"));
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(parse(b"<html>").is_err());
        let bad = br#"{"result":{"ipv4_cidrs":["not a network"],"ipv6_cidrs":[]},"success":true}"#;
        assert!(parse(bad).is_err());
    }
}
