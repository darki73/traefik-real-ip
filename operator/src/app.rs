//! Use cases: refreshing the source ranges and planning a resource.

use crate::domain::plan::{self, Plan, Selection};
use crate::domain::ranges::ProxyRanges;
use crate::ports::{RangeSource, Telemetry};
use traefik_real_ip::domain::Network;

/// The latest accepted answer of the source.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub ranges: ProxyRanges,
    pub etag: Option<String>,
    /// Seconds since the Unix epoch.
    pub fetched_at: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Refresh {
    /// A valid answer; `changed` compares it with the previous snapshot.
    Accepted { snapshot: Snapshot, changed: bool },
    /// The source answered with something that must not be used.
    Rejected(String),
    /// The source could not be reached or answered with an error.
    Failed(String),
}

/// Asks the source once and decides whether its answer replaces `current`.
pub async fn refresh(
    source: &impl RangeSource,
    current: Option<&Snapshot>,
    now: f64,
    telemetry: &impl Telemetry,
) -> Refresh {
    match source.fetch().await {
        Err(e) => {
            telemetry.fetch_failed();
            Refresh::Failed(e.0)
        }
        Ok(f) => {
            if let Err(e) = f.ranges.validate() {
                telemetry.rejected();
                return Refresh::Rejected(e.to_string());
            }
            telemetry.fetched(&f.ranges, now);
            let changed =
                current.is_none_or(|c| c.ranges.select(true, true) != f.ranges.select(true, true));
            Refresh::Accepted {
                snapshot: Snapshot {
                    ranges: f.ranges,
                    etag: f.etag,
                    fetched_at: now,
                },
                changed,
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SpecError(pub String);

/// Parses networks given as text (spec, status).
pub fn networks(field: &str, values: &[String]) -> Result<Vec<Network>, SpecError> {
    values
        .iter()
        .map(|v| {
            v.parse::<Network>()
                .map_err(|e| SpecError(format!("{field}: {e}")))
        })
        .collect()
}

/// Plans one resource. `applied_cloudflare` comes from the resource's status.
pub fn plan_resource(
    selection: &Selection,
    latest: Option<&Snapshot>,
    applied_cloudflare: &[Network],
) -> Plan {
    plan::plan(selection, latest.map(|s| &s.ranges), applied_cloudflare)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::ports::{Fetched, SourceError};

    struct FixedSource(Result<Fetched, SourceError>);

    impl RangeSource for FixedSource {
        async fn fetch(&self) -> Result<Fetched, SourceError> {
            self.0.clone()
        }
    }

    #[derive(Default)]
    struct Counts {
        fetched: AtomicU32,
        failed: AtomicU32,
        rejected: AtomicU32,
    }

    impl Telemetry for Counts {
        fn fetched(&self, _: &ProxyRanges, _: f64) {
            self.fetched.fetch_add(1, Ordering::SeqCst);
        }
        fn fetch_failed(&self) {
            self.failed.fetch_add(1, Ordering::SeqCst);
        }
        fn rejected(&self) {
            self.rejected.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn ranges() -> ProxyRanges {
        ProxyRanges {
            ipv4: vec!["173.245.48.0/20".parse().unwrap()],
            ipv6: vec!["2400:cb00::/32".parse().unwrap()],
        }
    }

    fn ok() -> FixedSource {
        FixedSource(Ok(Fetched {
            ranges: ranges(),
            etag: Some("e1".into()),
        }))
    }

    #[tokio::test]
    async fn first_answer_is_a_change() {
        let t = Counts::default();
        let r = refresh(&ok(), None, 1.0, &t).await;
        assert!(
            matches!(r, Refresh::Accepted { changed: true, .. }),
            "{r:?}"
        );
        assert_eq!(t.fetched.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn same_answer_is_not_a_change() {
        let t = Counts::default();
        let Refresh::Accepted { snapshot, .. } = refresh(&ok(), None, 1.0, &t).await else {
            panic!()
        };
        let r = refresh(&ok(), Some(&snapshot), 2.0, &t).await;
        assert!(
            matches!(r, Refresh::Accepted { changed: false, .. }),
            "{r:?}"
        );
    }

    #[tokio::test]
    async fn invalid_answer_is_rejected() {
        let t = Counts::default();
        let empty = FixedSource(Ok(Fetched {
            ranges: ProxyRanges::default(),
            etag: None,
        }));
        assert!(matches!(
            refresh(&empty, None, 1.0, &t).await,
            Refresh::Rejected(_)
        ));
        assert_eq!(t.rejected.load(Ordering::SeqCst), 1);
        assert_eq!(t.fetched.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn failure_is_reported() {
        let t = Counts::default();
        let down = FixedSource(Err(SourceError("timeout".into())));
        assert_eq!(
            refresh(&down, None, 1.0, &t).await,
            Refresh::Failed("timeout".into())
        );
        assert_eq!(t.failed.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn spec_networks_are_validated() {
        assert!(networks("networks", &["10.0.0.0/8".into()]).is_ok());
        let e = networks("networks", &["10.0.0.1/8".into()]).unwrap_err();
        assert!(e.0.starts_with("networks: "), "{e}");
    }
}
