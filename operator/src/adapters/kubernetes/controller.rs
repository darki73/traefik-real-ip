//! The `RealIpMiddleware` controller: plans each resource, applies its Middleware, writes status
//! and emits events. Owned Middlewares are watched, so edits to them are reverted.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::{Stream, StreamExt};
use kube::api::{Api, DynamicObject, Patch, PatchParams};
use kube::runtime::controller::{Action as Requeue, Controller};
use kube::runtime::watcher;
use kube::{Client, Resource, ResourceExt};
use serde_json::json;
use tokio::sync::watch;

use super::crd::{CloudflareStatus, Condition, RealIpMiddleware, RealIpMiddlewareStatus};
use super::events::Publisher;
use super::middleware;
use crate::adapters::lease::LeaderFlag;
use crate::adapters::metrics::Metrics;
use crate::app::{self, Snapshot};
use crate::domain::backoff;
use crate::domain::plan::Plan;
use crate::ports::Leadership;

const FIELD_MANAGER: &str = "traefik-real-ip-operator";
const WAIT_FOR_SOURCE: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("kubernetes: {0}")]
    Kube(#[from] kube::Error),
}

pub struct Context {
    pub client: Client,
    pub latest: watch::Receiver<Option<Snapshot>>,
    pub leader: LeaderFlag,
    pub metrics: Arc<Metrics>,
    pub events: Publisher,
    pub resync: Duration,
    attempts: Mutex<HashMap<String, u32>>,
}

impl Context {
    pub fn new(
        client: Client,
        latest: watch::Receiver<Option<Snapshot>>,
        leader: LeaderFlag,
        metrics: Arc<Metrics>,
        resync: Duration,
    ) -> Self {
        let instance = std::env::var("POD_NAME").unwrap_or_else(|_| FIELD_MANAGER.into());
        let events = Publisher::new(client.clone(), FIELD_MANAGER, instance);
        Self {
            client,
            latest,
            leader,
            metrics,
            events,
            resync,
            attempts: Mutex::new(HashMap::new()),
        }
    }

    fn retry_after(&self, key: &str) -> Duration {
        let mut a = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        let n = a.entry(key.to_string()).or_insert(0);
        let jitter = (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
            % 1000) as f64
            / 1000.0;
        let d = backoff::delay(*n, Duration::from_secs(5), Duration::from_secs(300), jitter);
        *n = n.saturating_add(1);
        d
    }

    fn succeeded(&self, key: &str) {
        self.attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
    }
}

fn now_rfc3339() -> String {
    humantime::format_rfc3339_seconds(SystemTime::now()).to_string()
}

fn rfc3339_of(secs: f64) -> String {
    humantime::format_rfc3339_seconds(UNIX_EPOCH + Duration::from_secs_f64(secs.max(0.0)))
        .to_string()
}

/// What the reconcile found, as the Ready condition and the status fields.
struct Outcome {
    ready: bool,
    reason: &'static str,
    message: String,
    middleware: Option<String>,
    trusted_networks: Option<i32>,
    cloudflare: Option<CloudflareStatus>,
    changed: bool,
}

impl Outcome {
    fn not_ready(reason: &'static str, message: String) -> Self {
        Self {
            ready: false,
            reason,
            message,
            middleware: None,
            trusted_networks: None,
            cloudflare: None,
            changed: false,
        }
    }
}

fn build_status(obj: &RealIpMiddleware, o: &Outcome) -> RealIpMiddlewareStatus {
    let prev = obj.status.clone().unwrap_or_default();
    let now = now_rfc3339();
    let status = if o.ready { "True" } else { "False" }.to_string();
    let transition = match prev.conditions.iter().find(|c| c.type_ == "Ready") {
        Some(c) if c.status == status => c.last_transition_time.clone(),
        _ => now.clone(),
    };
    RealIpMiddlewareStatus {
        observed_generation: obj.metadata.generation,
        conditions: vec![Condition {
            type_: "Ready".into(),
            status,
            reason: o.reason.into(),
            message: o.message.clone(),
            last_transition_time: transition,
            observed_generation: obj.metadata.generation,
        }],
        // Fields not determined by this reconcile keep their previous value, so a refused
        // update or a transient error never erases the fallback ranges.
        middleware: o.middleware.clone().or(prev.middleware),
        trusted_networks: o.trusted_networks.or(prev.trusted_networks),
        cloudflare: o.cloudflare.clone().or(prev.cloudflare),
        last_change_time: if o.changed {
            Some(now)
        } else {
            prev.last_change_time
        },
    }
}

async fn write_status(
    ctx: &Context,
    obj: &RealIpMiddleware,
    status: &RealIpMiddlewareStatus,
) -> Result<(), Error> {
    let api: Api<RealIpMiddleware> =
        Api::namespaced(ctx.client.clone(), &obj.namespace().unwrap_or_default());
    api.patch_status(
        &obj.name_any(),
        &PatchParams {
            field_manager: Some(FIELD_MANAGER.into()),
            ..Default::default()
        },
        &Patch::Merge(json!({ "status": status })),
    )
    .await?;
    Ok(())
}

/// Decides and applies; returns the outcome without writing status.
async fn apply(obj: &RealIpMiddleware, ctx: &Context) -> Result<Outcome, Error> {
    let selection = match obj.selection() {
        Ok(s) => s,
        Err(e) => return Ok(Outcome::not_ready("InvalidSpec", e.to_string())),
    };
    let ns = obj.namespace().unwrap_or_default();
    let name = obj.name_any();
    let api: Api<DynamicObject> =
        Api::namespaced_with(ctx.client.clone(), &ns, &middleware::api_resource());
    let existing = api.get_opt(&name).await?;
    if let Some(e) = &existing
        && !middleware::owned_by(e, obj)
    {
        return Ok(Outcome::not_ready(
            "Conflict",
            format!(
                "Middleware {ns}/{name} exists and is not managed by this resource; it is left unchanged"
            ),
        ));
    }

    let latest = ctx.latest.borrow().clone();
    let plan = app::plan_resource(&selection, latest.as_ref(), &obj.applied_cloudflare());
    let (trusted, cloudflare, change, from_fallback) = match plan {
        Plan::WaitForSource => {
            return Ok(Outcome::not_ready(
                "WaitingForSource",
                "no Cloudflare ranges fetched yet and none applied before".into(),
            ));
        }
        Plan::Refuse {
            change,
            previous_len,
            max_removed_percent,
        } => {
            return Ok(Outcome::not_ready(
                "ChangeRefused",
                format!(
                    "the Cloudflare update would remove {} of {previous_len} ranges (more than {max_removed_percent} %); the Middleware keeps the previous ranges. Raise trustedProxies.cloudflare.maxRemovedPercent to accept it. Update: {change}",
                    change.removed.len()
                ),
            ));
        }
        Plan::Apply {
            trusted,
            cloudflare,
            change,
            from_fallback,
        } => (trusted, cloudflare, change, from_fallback),
    };

    let config = match middleware::plugin_config(obj, &trusted) {
        Ok(c) => c,
        Err(e) => return Ok(Outcome::not_ready("InvalidSpec", e)),
    };
    let current = existing
        .as_ref()
        .map(|e| e.data["spec"]["plugin"][&obj.spec.plugin].clone());
    let changed = current.as_ref() != Some(&config);
    let desired = middleware::desired(obj, config);
    api.patch(
        &name,
        &PatchParams::apply(FIELD_MANAGER).force(),
        &Patch::Apply(&desired),
    )
    .await?;

    if changed {
        let note = match (&existing, change.is_empty()) {
            (None, _) => format!(
                "Middleware {name} created with {} trusted networks",
                trusted.len()
            ),
            (Some(_), false) => format!("Cloudflare ranges {change}"),
            (Some(_), true) => format!(
                "Middleware {name} updated ({} trusted networks)",
                trusted.len()
            ),
        };
        tracing::info!(resource = %obj.key(), change = %note, "middleware written");
        ctx.metrics.changed(&obj.key());
        ctx.events.publish(obj, false, "Applied", &note).await;
    }

    // None keeps the previous status (fallback ranges); an empty one clears it when Cloudflare
    // is no longer selected.
    let cloudflare_status = match (selection.cloudflare.is_some(), from_fallback) {
        (false, _) => Some(CloudflareStatus::default()),
        (true, true) => None,
        (true, false) => latest.as_ref().map(|s| CloudflareStatus {
            ranges: cloudflare.iter().map(ToString::to_string).collect(),
            etag: s.etag.clone(),
            fetched_at: Some(rfc3339_of(s.fetched_at)),
        }),
    };
    let (reason, message) = if from_fallback {
        (
            "SourceUnavailable",
            "Cloudflare not reached since start; the Middleware keeps the ranges applied before"
                .to_string(),
        )
    } else {
        (
            "Applied",
            format!("Middleware {name} trusts {} networks", trusted.len()),
        )
    };
    Ok(Outcome {
        ready: true,
        reason,
        message,
        middleware: Some(name),
        trusted_networks: Some(i32::try_from(trusted.len()).unwrap_or(i32::MAX)),
        cloudflare: cloudflare_status,
        changed,
    })
}

async fn reconcile(obj: Arc<RealIpMiddleware>, ctx: Arc<Context>) -> Result<Requeue, Error> {
    if !ctx.leader.is_leader() {
        return Ok(Requeue::requeue(Duration::from_secs(10)));
    }
    let key = obj.key();
    if obj.meta().deletion_timestamp.is_some() {
        // The Middleware is garbage-collected through its owner reference.
        ctx.metrics.forget(&key);
        return Ok(Requeue::await_change());
    }
    let prev_reason = obj
        .status
        .as_ref()
        .and_then(|s| s.conditions.iter().find(|c| c.type_ == "Ready"))
        .map(|c| c.reason.clone());

    let outcome = apply(&obj, &ctx).await?;
    write_status(&ctx, &obj, &build_status(&obj, &outcome)).await?;
    ctx.metrics.resource(&key, outcome.ready);

    if prev_reason.as_deref() != Some(outcome.reason) {
        if outcome.reason == "ChangeRefused" {
            ctx.metrics.refused(&key);
        }
        if !outcome.ready {
            tracing::warn!(resource = %key, reason = outcome.reason, message = %outcome.message, "not ready");
            ctx.events
                .publish(obj.as_ref(), true, outcome.reason, &outcome.message)
                .await;
        }
    }
    ctx.succeeded(&key);
    Ok(match outcome.reason {
        "WaitingForSource" => Requeue::requeue(WAIT_FOR_SOURCE),
        "InvalidSpec" => Requeue::await_change(),
        _ => Requeue::requeue(ctx.resync),
    })
}

fn error_policy(obj: Arc<RealIpMiddleware>, err: &Error, ctx: Arc<Context>) -> Requeue {
    let key = obj.key();
    let delay = ctx.retry_after(&key);
    tracing::warn!(resource = %key, error = %err, retry_in = ?delay, "reconcile failed");
    Requeue::requeue(delay)
}

/// Builds the controller: watches the resources and the Middlewares they own.
pub fn controller(
    api: Api<RealIpMiddleware>,
    middlewares: Api<DynamicObject>,
) -> Controller<RealIpMiddleware> {
    Controller::new(api, watcher::Config::default()).owns_with(
        middlewares,
        middleware::api_resource(),
        watcher::Config::default().labels(&format!(
            "app.kubernetes.io/managed-by={}",
            middleware::MANAGED_BY
        )),
    )
}

/// Runs the controller until `shutdown` resolves. Every item of `trigger` reconciles all
/// resources (new source ranges, leadership gained).
pub async fn run<T>(
    c: Controller<RealIpMiddleware>,
    ctx: Arc<Context>,
    trigger: T,
    shutdown: impl std::future::Future<Output = ()> + Send + Sync + 'static,
) where
    T: Stream<Item = ()> + Send + 'static,
{
    c.reconcile_all_on(trigger)
        .graceful_shutdown_on(shutdown)
        .run(reconcile, error_policy, ctx)
        .for_each(|r| async move {
            if let Err(e) = r {
                tracing::debug!(error = %e, "controller event");
            }
        })
        .await;
}
