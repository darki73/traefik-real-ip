//! The `RealIpMiddleware` custom resource: declares a traefik-real-ip Middleware whose trusted
//! proxies the operator keeps current.

use kube::{CustomResource, KubeSchema};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::domain::plan::{CloudflareSelection, Selection};

pub const GROUP: &str = "traefik-real-ip.darki73.github.io";

#[derive(CustomResource, KubeSchema, Debug, Clone, PartialEq, Deserialize, Serialize)]
#[kube(
    group = "traefik-real-ip.darki73.github.io",
    version = "v1alpha1",
    kind = "RealIpMiddleware",
    namespaced,
    status = "RealIpMiddlewareStatus",
    shortname = "realip",
    category = "traefik",
    printcolumn = r#"{"name":"Networks","type":"integer","jsonPath":".status.trustedNetworks"}"#,
    printcolumn = r#"{"name":"Ready","type":"string","jsonPath":".status.conditions[?(@.type==\"Ready\")].status"}"#,
    printcolumn = r#"{"name":"Reason","type":"string","jsonPath":".status.conditions[?(@.type==\"Ready\")].reason"}"#,
    printcolumn = r#"{"name":"Fetched","type":"date","jsonPath":".status.cloudflare.fetchedAt"}"#,
    printcolumn = r#"{"name":"Changed","type":"date","jsonPath":".status.lastChangeTime"}"#
)]
#[serde(rename_all = "camelCase")]
pub struct RealIpMiddlewareSpec {
    /// The plugin's name in Traefik's static configuration
    /// (`experimental.localPlugins.<name>` or `experimental.plugins.<name>`).
    #[serde(default = "default_plugin")]
    #[schemars(length(min = 1))]
    pub plugin: String,
    pub trusted_proxies: TrustedProxies,
    /// Header the trusted proxy puts the client address in (plugin default: CF-Connecting-IP).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_ip_header: Option<String>,
    /// Header the client address is written to (plugin default: X-Real-Ip).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub real_ip_header: Option<String>,
    /// Remove the client header from requests whose peer is not trusted (plugin default: true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strip_untrusted: Option<bool>,
    /// Replace X-Forwarded-For with the client address for trusted peers (plugin default: true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarded_for: Option<bool>,
}

fn default_plugin() -> String {
    "real-ip".into()
}

#[derive(KubeSchema, Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[x_kube(validation = Rule::new("has(self.cloudflare) || (has(self.networks) && size(self.networks) > 0)").message("trust Cloudflare, list networks, or both"))]
#[serde(rename_all = "camelCase")]
pub struct TrustedProxies {
    /// Trust Cloudflare's published ranges, kept current by the operator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare: Option<CloudflareRanges>,
    /// Further trusted networks (CIDR or single address), e.g. an internal load balancer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CloudflareRanges {
    #[serde(default = "yes")]
    pub ipv4: bool,
    #[serde(default = "yes")]
    pub ipv6: bool,
    /// The largest share (percent) of the applied Cloudflare ranges one update may remove.
    /// Larger removals are refused and reported; 100 accepts any update.
    #[serde(default = "default_max_removed")]
    #[schemars(range(min = 0, max = 100))]
    pub max_removed_percent: i32,
}

fn yes() -> bool {
    true
}

fn default_max_removed() -> i32 {
    50
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RealIpMiddlewareStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_generation: Option<i64>,
    #[serde(default)]
    pub conditions: Vec<Condition>,
    /// Name of the generated Middleware (same namespace).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub middleware: Option<String>,
    /// Number of networks the Middleware trusts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trusted_networks: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare: Option<CloudflareStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_change_time: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CloudflareStatus {
    /// The Cloudflare ranges in the Middleware. Also used when the source is unreachable
    /// after a restart.
    #[serde(default)]
    pub ranges: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    /// When the ranges in use were fetched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<String>,
}

/// A standard Kubernetes-style condition.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Condition {
    #[serde(rename = "type")]
    pub type_: String,
    /// "True", "False" or "Unknown".
    pub status: String,
    pub reason: String,
    pub message: String,
    pub last_transition_time: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_generation: Option<i64>,
}

impl RealIpMiddleware {
    /// `<namespace>/<name>`.
    pub fn key(&self) -> String {
        format!(
            "{}/{}",
            self.metadata.namespace.as_deref().unwrap_or_default(),
            self.metadata.name.as_deref().unwrap_or_default()
        )
    }

    /// The selection, with networks already parsed.
    pub fn selection(&self) -> Result<Selection, crate::app::SpecError> {
        let tp = &self.spec.trusted_proxies;
        Ok(Selection {
            cloudflare: tp.cloudflare.as_ref().map(|c| CloudflareSelection {
                ipv4: c.ipv4,
                ipv6: c.ipv6,
                max_removed_percent: c.max_removed_percent.clamp(0, 100) as u8,
            }),
            networks: crate::app::networks("trustedProxies.networks", &tp.networks)?,
        })
    }

    /// The Cloudflare ranges applied last time, from the status.
    pub fn applied_cloudflare(&self) -> Vec<traefik_real_ip::domain::Network> {
        self.status
            .as_ref()
            .and_then(|s| s.cloudflare.as_ref())
            .map(|c| c.ranges.iter().filter_map(|r| r.parse().ok()).collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use kube::CustomResourceExt;

    use super::*;

    #[test]
    fn crd_has_validation_and_columns() {
        let crd = serde_json::to_value(RealIpMiddleware::crd()).unwrap();
        let text = crd.to_string();
        assert_eq!(crd["spec"]["group"], GROUP);
        assert_eq!(crd["spec"]["scope"], "Namespaced");
        assert!(text.contains("x-kubernetes-validations"), "{text}");
        assert!(text.contains("has(self.cloudflare)"));
        assert!(text.contains(r#""name":"Ready""#));
    }

    #[test]
    fn spec_defaults() {
        let spec: RealIpMiddlewareSpec =
            serde_json::from_str(r#"{"trustedProxies":{"cloudflare":{}}}"#).unwrap();
        assert_eq!(spec.plugin, "real-ip");
        let cf = spec.trusted_proxies.cloudflare.unwrap();
        assert!(cf.ipv4 && cf.ipv6);
        assert_eq!(cf.max_removed_percent, 50);
    }

    #[test]
    fn selection_rejects_bad_networks() {
        let mut r = RealIpMiddleware::new(
            "x",
            serde_json::from_str(r#"{"trustedProxies":{"networks":["10.0.0.1/8"]}}"#).unwrap(),
        );
        r.metadata.namespace = Some("traefik".into());
        assert!(r.selection().is_err());
        assert_eq!(r.key(), "traefik/x");
    }
}
