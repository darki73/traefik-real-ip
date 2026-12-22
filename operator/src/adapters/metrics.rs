//! Prometheus metrics, health and readiness endpoints.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::{StatusCode, header};
use axum::routing::get;
use prometheus_client::encoding::text::encode;
use prometheus_client::metrics::counter::Counter;
use prometheus_client::metrics::family::Family;
use prometheus_client::metrics::gauge::Gauge;
use prometheus_client::registry::Registry;

use crate::domain::ranges::ProxyRanges;
use crate::ports::Telemetry;

type Labels = Vec<(String, String)>;

fn l(pairs: &[(&str, &str)]) -> Labels {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

pub struct Metrics {
    registry: Registry,
    ready: AtomicBool,
    blocked: Mutex<Option<String>>,
    permissions_ok: Gauge,
    leader: Gauge,
    source_ranges: Family<Labels, Gauge>,
    source_last_success: Gauge<f64, AtomicU64>,
    source_failures: Counter,
    source_rejected: Counter,
    middleware_ready: Family<Labels, Gauge>,
    middleware_changes: Family<Labels, Counter>,
    middleware_refused: Family<Labels, Counter>,
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

impl Metrics {
    pub fn new() -> Self {
        let mut registry = Registry::with_prefix("traefik_real_ip_operator");
        let m = Self {
            registry: Registry::default(),
            ready: AtomicBool::new(false),
            blocked: Mutex::new(None),
            permissions_ok: Gauge::default(),
            leader: Gauge::default(),
            source_ranges: Family::default(),
            source_last_success: Gauge::default(),
            source_failures: Counter::default(),
            source_rejected: Counter::default(),
            middleware_ready: Family::default(),
            middleware_changes: Family::default(),
            middleware_refused: Family::default(),
        };
        let info = Family::<Labels, Gauge>::default();
        info.get_or_create(&l(&[("version", env!("CARGO_PKG_VERSION"))]))
            .set(1);
        registry.register("build_info", "Version of this build", info);
        registry.register(
            "leader",
            "1 while this instance holds the lease and may write",
            m.leader.clone(),
        );
        registry.register(
            "permissions_ok",
            "1 when the operator may manage RealIpMiddlewares in the watched namespace (0 = RBAC grant missing)",
            m.permissions_ok.clone(),
        );
        registry.register(
            "cloudflare_ranges",
            "Ranges in the latest accepted Cloudflare answer, per family",
            m.source_ranges.clone(),
        );
        registry.register(
            "cloudflare_last_success_timestamp_seconds",
            "When the latest Cloudflare answer was accepted",
            m.source_last_success.clone(),
        );
        registry.register(
            "cloudflare_fetch_failures",
            "Cloudflare requests that failed",
            m.source_failures.clone(),
        );
        registry.register(
            "cloudflare_rejected",
            "Cloudflare answers rejected as invalid (empty family, too broad, wrong family)",
            m.source_rejected.clone(),
        );
        registry.register(
            "middleware_ready",
            "1 when the resource's Middleware is applied with the current ranges",
            m.middleware_ready.clone(),
        );
        registry.register(
            "middleware_changes",
            "Changes written to the resource's Middleware",
            m.middleware_changes.clone(),
        );
        registry.register(
            "middleware_refused",
            "Source updates refused because they would remove too many ranges at once",
            m.middleware_refused.clone(),
        );
        Self { registry, ..m }
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        let _ = encode(&mut out, &self.registry);
        out
    }

    pub fn set_ready(&self, ready: bool) {
        self.ready.store(ready, Ordering::SeqCst);
    }

    /// Why the operator cannot work (`None` = nothing blocks it). Shown by /readyz.
    pub fn set_blocked(&self, reason: Option<String>) {
        self.permissions_ok.set(i64::from(reason.is_none()));
        *self.blocked.lock().unwrap_or_else(|e| e.into_inner()) = reason;
    }

    fn not_ready_reason(&self) -> Option<String> {
        if let Some(b) = self
            .blocked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Some(b);
        }
        (!self.ready.load(Ordering::SeqCst)).then(|| "starting".to_string())
    }

    pub fn leadership(&self, leader: bool) {
        self.leader.set(i64::from(leader));
    }

    pub fn resource(&self, key: &str, ready: bool) {
        self.middleware_ready
            .get_or_create(&l(&[("resource", key)]))
            .set(i64::from(ready));
    }

    pub fn changed(&self, key: &str) {
        self.middleware_changes
            .get_or_create(&l(&[("resource", key)]))
            .inc();
    }

    pub fn refused(&self, key: &str) {
        self.middleware_refused
            .get_or_create(&l(&[("resource", key)]))
            .inc();
    }

    pub fn forget(&self, key: &str) {
        let labels = l(&[("resource", key)]);
        self.middleware_ready.remove(&labels);
        self.middleware_changes.remove(&labels);
        self.middleware_refused.remove(&labels);
    }
}

impl Telemetry for Metrics {
    fn fetched(&self, ranges: &ProxyRanges, at_secs: f64) {
        self.source_ranges
            .get_or_create(&l(&[("family", "ipv4")]))
            .set(ranges.ipv4.len() as i64);
        self.source_ranges
            .get_or_create(&l(&[("family", "ipv6")]))
            .set(ranges.ipv6.len() as i64);
        self.source_last_success.set(at_secs);
    }

    fn fetch_failed(&self) {
        self.source_failures.inc();
    }

    fn rejected(&self) {
        self.source_rejected.inc();
    }
}

pub fn router(metrics: Arc<Metrics>) -> Router {
    let render = metrics.clone();
    Router::new()
        .route(
            "/metrics",
            get(move || {
                let m = render.clone();
                async move {
                    (
                        [(
                            header::CONTENT_TYPE,
                            "application/openmetrics-text; version=1.0.0; charset=utf-8",
                        )],
                        m.render(),
                    )
                }
            }),
        )
        .route("/healthz", get(|| async { (StatusCode::OK, "ok") }))
        .route(
            "/readyz",
            get(move || {
                let m = metrics.clone();
                async move {
                    match m.not_ready_reason() {
                        None => (StatusCode::OK, "ok".to_string()),
                        Some(r) => (StatusCode::SERVICE_UNAVAILABLE, r),
                    }
                }
            }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_registered_metrics() {
        let m = Metrics::new();
        m.leadership(true);
        m.set_blocked(None);
        m.fetched(
            &ProxyRanges {
                ipv4: vec!["173.245.48.0/20".parse().unwrap()],
                ipv6: vec!["2400:cb00::/32".parse().unwrap()],
            },
            100.0,
        );
        m.resource("traefik/client-ip", true);
        m.changed("traefik/client-ip");
        let out = m.render();
        for name in [
            "traefik_real_ip_operator_build_info",
            "traefik_real_ip_operator_leader 1",
            "traefik_real_ip_operator_permissions_ok 1",
            r#"traefik_real_ip_operator_cloudflare_ranges{family="ipv4"} 1"#,
            "traefik_real_ip_operator_cloudflare_last_success_timestamp_seconds 100",
            r#"traefik_real_ip_operator_middleware_ready{resource="traefik/client-ip"} 1"#,
            r#"traefik_real_ip_operator_middleware_changes_total{resource="traefik/client-ip"} 1"#,
        ] {
            assert!(out.contains(name), "{name} missing in\n{out}");
        }
    }

    #[test]
    fn readiness_reason() {
        let m = Metrics::new();
        assert_eq!(m.not_ready_reason().as_deref(), Some("starting"));
        m.set_ready(true);
        assert_eq!(m.not_ready_reason(), None);
        m.set_blocked(Some("missing patch middlewares".into()));
        assert_eq!(
            m.not_ready_reason().as_deref(),
            Some("missing patch middlewares")
        );
    }
}
