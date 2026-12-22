//! What the operator needs from the outside world.

use std::future::Future;

use crate::domain::ranges::ProxyRanges;

/// One answer from a range source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    pub ranges: ProxyRanges,
    /// The source's version marker, when it publishes one.
    pub etag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SourceError(pub String);

/// Publishes proxy ranges (e.g. Cloudflare's API).
pub trait RangeSource: Send + Sync {
    fn fetch(&self) -> impl Future<Output = Result<Fetched, SourceError>> + Send;
}

/// Whether this instance may write.
pub trait Leadership: Send + Sync {
    fn is_leader(&self) -> bool;
}

/// Where fetch results are reported (metrics).
pub trait Telemetry: Send + Sync {
    fn fetched(&self, ranges: &ProxyRanges, at_secs: f64);
    fn fetch_failed(&self);
    fn rejected(&self);
}
