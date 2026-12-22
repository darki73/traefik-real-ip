use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use kube::CustomResourceExt;
use kube::api::{Api, DynamicObject};
use tokio::sync::watch;
use traefik_real_ip_operator::adapters::cloudflare::{self, Cloudflare};
use traefik_real_ip_operator::adapters::kubernetes::access;
use traefik_real_ip_operator::adapters::kubernetes::controller::{self, Context};
use traefik_real_ip_operator::adapters::kubernetes::crd::RealIpMiddleware;
use traefik_real_ip_operator::adapters::kubernetes::middleware;
use traefik_real_ip_operator::adapters::lease::{LeaderFlag, LeaseElector};
use traefik_real_ip_operator::adapters::metrics::{Metrics, router};
use traefik_real_ip_operator::runtime;

const USAGE: &str = "usage: traefik-real-ip-operator [options]

  --watch-namespace NS   manage RealIpMiddlewares in NS only (default: all namespaces)
  --source-url URL       Cloudflare range API (default https://api.cloudflare.com/client/v4/ips)
  --refresh DURATION     how often the ranges are fetched (default 6h)
  --resync DURATION      how often every resource is re-applied (default 1h)
  --listen ADDR          metrics and health endpoints (default 0.0.0.0:9090)
  --lease-name NAME      leader election Lease (default traefik-real-ip-operator)
  --lease-namespace NS   namespace of the Lease (default $POD_NAMESPACE, else the client's)
  --no-leader-election   act as the only instance
  --print-crd            print the RealIpMiddleware CustomResourceDefinition (JSON) and exit
  --version";

struct Args {
    watch_namespace: Option<String>,
    source_url: String,
    refresh: Duration,
    resync: Duration,
    listen: String,
    lease_name: String,
    lease_namespace: Option<String>,
    leader_election: bool,
}

fn duration(flag: &str, v: Option<String>) -> Result<Duration, String> {
    let v = v.ok_or(format!("{flag} needs a duration"))?;
    let d = humantime::parse_duration(&v).map_err(|e| format!("{flag}: {e}"))?;
    if d < Duration::from_secs(1) {
        return Err(format!("{flag} must be at least 1s"));
    }
    Ok(d)
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        watch_namespace: None,
        source_url: cloudflare::DEFAULT_URL.into(),
        refresh: Duration::from_secs(6 * 3600),
        resync: Duration::from_secs(3600),
        listen: "0.0.0.0:9090".into(),
        lease_name: "traefik-real-ip-operator".into(),
        lease_namespace: std::env::var("POD_NAMESPACE")
            .ok()
            .filter(|s| !s.is_empty()),
        leader_election: true,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--watch-namespace" => {
                a.watch_namespace = Some(it.next().ok_or("--watch-namespace needs a namespace")?)
            }
            "--source-url" => a.source_url = it.next().ok_or("--source-url needs a URL")?,
            "--refresh" => a.refresh = duration("--refresh", it.next())?,
            "--resync" => a.resync = duration("--resync", it.next())?,
            "--listen" => a.listen = it.next().ok_or("--listen needs an address")?,
            "--lease-name" => a.lease_name = it.next().ok_or("--lease-name needs a name")?,
            "--lease-namespace" => {
                a.lease_namespace = Some(it.next().ok_or("--lease-namespace needs a namespace")?)
            }
            "--no-leader-election" => a.leader_election = false,
            "--print-crd" => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&RealIpMiddleware::crd()).expect("CRD serializes")
                );
                std::process::exit(0);
            }
            "--version" => {
                println!("traefik-real-ip-operator {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other}\n\n{USAGE}")),
        }
    }
    Ok(a)
}

fn fail(code: u8, msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("{msg}");
    ExitCode::from(code)
}

async fn shutdown_signal(tx: watch::Sender<bool>) {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutting down");
    let _ = tx.send(true);
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => return fail(64, e),
    };
    let source = match Cloudflare::new(&args.source_url, Duration::from_secs(15)) {
        Ok(s) => s,
        Err(e) => return fail(70, e),
    };
    let client = match kube::Client::try_default().await {
        Ok(c) => c,
        Err(e) => return fail(70, format!("kubernetes client: {e}")),
    };
    let metrics = Arc::new(Metrics::new());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(shutdown_signal(shutdown_tx));

    let listener = match tokio::net::TcpListener::bind(&args.listen).await {
        Ok(l) => l,
        Err(e) => return fail(71, format!("cannot listen on {}: {e}", args.listen)),
    };
    let mut server_rx = shutdown_rx.clone();
    let server = tokio::spawn(
        axum::serve(listener, router(metrics.clone()))
            .with_graceful_shutdown(async move {
                let _ = server_rx.changed().await;
            })
            .into_future(),
    );

    let (flag, elector) = if args.leader_election {
        let identity = std::env::var("POD_NAME").unwrap_or_default();
        if identity.is_empty() {
            return fail(
                78,
                "leader election needs this instance's identity in $POD_NAME (or --no-leader-election)",
            );
        }
        let ns = args
            .lease_namespace
            .clone()
            .unwrap_or_else(|| client.default_namespace().to_string());
        let e = LeaseElector::new(
            client.clone(),
            &ns,
            &args.lease_name,
            identity,
            Duration::from_secs(15),
            Duration::from_secs(5),
        );
        let flag = e.flag();
        (flag, Some(tokio::spawn(e.run(shutdown_rx.clone()))))
    } else {
        (LeaderFlag::new(true), None)
    };

    let (latest_tx, latest_rx) = watch::channel(None);
    let (trigger_tx, trigger_rx) = watch::channel(0u64);
    tokio::spawn(runtime::watch_source(
        source,
        args.refresh,
        latest_tx,
        trigger_tx.clone(),
        metrics.clone(),
        shutdown_rx.clone(),
    ));
    let report = metrics.clone();
    tokio::spawn(runtime::watch_leadership(
        flag.clone(),
        move |l| report.leadership(l),
        trigger_tx,
        shutdown_rx.clone(),
    ));

    // Start watching only once the operator may: a missing grant gives one clear message
    // instead of a stream of 403s; the check repeats until the grant appears.
    let scope = args.watch_namespace.clone();
    let mut wait_rx = shutdown_rx.clone();
    let mut last: Option<String> = None;
    loop {
        match access::missing(&client, scope.as_deref()).await {
            Ok(m) if m.is_empty() => {
                metrics.set_blocked(None);
                if last.is_some() {
                    tracing::info!("permissions granted, starting the controller");
                }
                break;
            }
            Ok(m) => {
                let msg = access::explain(scope.as_deref(), &m);
                if last.as_deref() != Some(msg.as_str()) {
                    tracing::error!("{msg}");
                }
                metrics.set_blocked(Some(msg.clone()));
                last = Some(msg);
            }
            Err(e) => tracing::warn!(error = %e, "permission check failed; retrying"),
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(30)) => {}
            _ = wait_rx.changed() => return ExitCode::SUCCESS,
        }
    }

    let (resources, middlewares): (Api<RealIpMiddleware>, Api<DynamicObject>) = match &scope {
        Some(ns) => (
            Api::namespaced(client.clone(), ns),
            Api::namespaced_with(client.clone(), ns, &middleware::api_resource()),
        ),
        None => (
            Api::all(client.clone()),
            Api::all_with(client.clone(), &middleware::api_resource()),
        ),
    };
    tracing::info!(
        namespace = scope.as_deref().unwrap_or("(all)"),
        source = %args.source_url,
        refresh = %humantime::format_duration(args.refresh),
        "started"
    );
    let c = controller::controller(resources, middlewares);
    let ready_store = c.store();
    let ready_metrics = metrics.clone();
    tokio::spawn(async move {
        if ready_store.wait_until_ready().await.is_ok() {
            ready_metrics.set_ready(true);
        }
    });
    let ctx = Arc::new(Context::new(
        client,
        latest_rx,
        flag,
        metrics.clone(),
        args.resync,
    ));
    let mut stop = shutdown_rx.clone();
    controller::run(c, ctx, runtime::changes(trigger_rx), async move {
        let _ = stop.changed().await;
    })
    .await;

    if let Some(e) = elector {
        let _ = e.await;
    }
    let _ = server.await;
    ExitCode::SUCCESS
}
