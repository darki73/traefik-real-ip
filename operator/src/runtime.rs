//! Long-running loops: refreshing the source ranges and following leadership.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::Stream;
use tokio::sync::watch;

use crate::app::{self, Refresh, Snapshot};
use crate::domain::backoff;
use crate::domain::ranges::Change;
use crate::ports::{Leadership, RangeSource, Telemetry};

const RETRY_BASE: Duration = Duration::from_secs(60);
const RETRY_MAX: Duration = Duration::from_secs(1800);

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn jitter() -> f64 {
    f64::from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
            % 1000,
    ) / 1000.0
}

/// A stream that yields once per change of `rx`.
pub fn changes<T: Clone + Send + Sync + 'static>(
    rx: watch::Receiver<T>,
) -> impl Stream<Item = ()> + Send + 'static {
    futures::stream::unfold(rx, |mut rx| async move {
        rx.changed().await.ok()?;
        Some(((), rx))
    })
}

async fn sleep_or_shutdown(d: Duration, shutdown: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(d) => false,
        _ = shutdown.changed() => true,
    }
}

/// Asks the source every `every` (with backoff after failures) and publishes accepted answers.
/// `trigger` is bumped after every accepted answer, so all resources are reconciled.
pub async fn watch_source<S: RangeSource, T: Telemetry>(
    source: S,
    every: Duration,
    tx: watch::Sender<Option<Snapshot>>,
    trigger: watch::Sender<u64>,
    telemetry: Arc<T>,
    mut shutdown: watch::Receiver<bool>,
) {
    // A retry never waits longer than the regular interval.
    let retry_base = RETRY_BASE.min(every);
    let retry_max = RETRY_MAX.min(every).max(retry_base);
    let mut failures = 0u32;
    loop {
        let current = tx.borrow().clone();
        let wait = match app::refresh(&source, current.as_ref(), now_secs(), telemetry.as_ref())
            .await
        {
            Refresh::Accepted { snapshot, changed } => {
                if changed {
                    let before = current
                        .map(|c| c.ranges.select(true, true))
                        .unwrap_or_default();
                    let change = Change::between(&before, &snapshot.ranges.select(true, true));
                    tracing::info!(
                        ipv4 = snapshot.ranges.ipv4.len(),
                        ipv6 = snapshot.ranges.ipv6.len(),
                        etag = snapshot.etag.as_deref().unwrap_or(""),
                        change = %change,
                        "cloudflare ranges"
                    );
                }
                failures = 0;
                tx.send_replace(Some(snapshot));
                trigger.send_modify(|n| *n += 1);
                every
            }
            Refresh::Rejected(e) => {
                tracing::warn!(error = %e, "cloudflare answer rejected; keeping the previous ranges");
                failures = failures.saturating_add(1);
                backoff::delay(failures - 1, retry_base, retry_max, jitter())
            }
            Refresh::Failed(e) => {
                tracing::warn!(error = %e, "cloudflare not reachable; keeping the previous ranges");
                failures = failures.saturating_add(1);
                backoff::delay(failures - 1, retry_base, retry_max, jitter())
            }
        };
        if sleep_or_shutdown(wait, &mut shutdown).await {
            return;
        }
    }
}

/// Reports leadership and bumps `trigger` when this instance becomes leader, so it reconciles
/// everything at once instead of waiting for the next resync.
pub async fn watch_leadership<L: Leadership>(
    leader: L,
    report: impl Fn(bool) + Send,
    trigger: watch::Sender<u64>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut was = false;
    loop {
        let now = leader.is_leader();
        report(now);
        if now && !was {
            trigger.send_modify(|n| *n += 1);
        }
        was = now;
        if sleep_or_shutdown(Duration::from_secs(2), &mut shutdown).await {
            return;
        }
    }
}
