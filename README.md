# traefik-real-ip

Real client IPs behind trusted proxies (such as Cloudflare) for [Traefik](https://traefik.io), as two parts
released together:

- **plugin**: a Traefik middleware, written in Rust and compiled to WebAssembly. It takes the client
  address from a header sent by trusted proxies and writes it to `X-Real-Ip` and `X-Forwarded-For`.
- **operator**: a Kubernetes operator that generates the plugin's Middleware from a `RealIpMiddleware`
  resource and keeps the trusted ranges current from Cloudflare's published list.

## Plugin

For every request, the plugin checks the address of the connection itself:

| Connection from | `CF-Connecting-IP` | Result |
|---|---|---|
| a trusted proxy | one valid IP | `X-Real-Ip` and `X-Forwarded-For` are set to that IP |
| a trusted proxy | missing, repeated or not an IP | request unchanged |
| anyone else | anything | `CF-Connecting-IP` is removed, so it cannot be spoofed past Traefik |

Traefik appends the connecting proxy to `X-Forwarded-For` when it forwards the request, so the backend sees
`X-Forwarded-For: <client>, <proxy>`. Traefik's own handling of these headers for untrusted peers stays in
place; the entrypoint does not need to trust the proxy's ranges (`forwardedHeaders.trustedIPs`).

| Option | Default | Description |
|---|---|---|
| `trustedProxies` | (required) | Networks whose connections may name the client: CIDRs or single addresses, IPv4 and IPv6. A list or a comma-separated string. |
| `clientIpHeader` | `CF-Connecting-IP` | Header the trusted proxy puts the client address in. |
| `realIpHeader` | `X-Real-Ip` | Header the client address is written to. |
| `stripUntrusted` | `true` | Remove `clientIpHeader` from requests whose peer is not trusted. |
| `forwardedFor` | `true` | Replace `X-Forwarded-For` with the client address for trusted peers. |

Unknown options and an empty `trustedProxies` are rejected. A middleware with an invalid configuration fails
to build: Traefik logs the error and does not serve its routers.

### Installing the plugin

The plugin runs as a Traefik [local plugin](https://doc.traefik.io/traefik/plugins/) from
`/plugins-local/src/github.com/darki73/traefik-real-ip/` (`plugin.wasm` and `.traefik.yml`). Each release
provides it in two forms:

- `ghcr.io/darki73/traefik-real-ip-plugin:<version>`: an OCI image with just these two files, to mount as a
  Kubernetes [image volume](https://kubernetes.io/docs/concepts/storage/volumes/#image). See
  [examples/traefik/values.yaml](examples/traefik/values.yaml) for the Traefik Helm chart.
- `traefik-real-ip-<version>.zip` on the release page, to unpack into that directory.

```yaml
experimental:
  localPlugins:
    real-ip:
      moduleName: github.com/darki73/traefik-real-ip
```

Without the operator, define the Middleware yourself:

```yaml
apiVersion: traefik.io/v1alpha1
kind: Middleware
metadata:
  name: client-ip
spec:
  plugin:
    real-ip:
      trustedProxies: ["173.245.48.0/20", "2400:cb00::/32"]   # ... all of Cloudflare's ranges
```

## Operator

```yaml
apiVersion: traefik-real-ip.darki73.github.io/v1alpha1
kind: RealIpMiddleware
metadata:
  name: client-ip
  namespace: traefik
spec:
  trustedProxies:
    cloudflare: {}            # IPv4 and IPv6, kept current
    networks: [10.0.0.0/8]    # further trusted networks
```

The operator creates the Middleware `traefik/client-ip`, owned by the resource, with Cloudflare's ranges
plus the listed networks. It fetches Cloudflare's list (`https://api.cloudflare.com/client/v4/ips`) every
6 hours and updates every Middleware when the list changes. Traefik picks up the change without a restart.

Safety:

- An answer without IPv4 or IPv6 ranges, with networks broader than /8 (IPv4) or /16 (IPv6), or with
  ranges under the wrong family is rejected.
- An update that would remove more than `maxRemovedPercent` (default 50) of the applied ranges at once is
  refused: the Middleware keeps its ranges and the resource reports `ChangeRefused`.
- While Cloudflare is unreachable, Middlewares keep their ranges. After a restart, the ranges recorded in the
  resource's status are used until the next successful fetch (`SourceUnavailable`).
- An existing Middleware that the resource does not own is never overwritten (`Conflict`).
- The generated plugin configuration is checked by the plugin's own parser before it is written
  (`InvalidSpec` otherwise).
- Edits to a generated Middleware are reverted.

```
$ kubectl get realip -n traefik
NAME        NETWORKS   READY   REASON    FETCHED                CHANGED
client-ip   23         True    Applied   2026-12-22T10:00:00Z   2026-12-22T10:00:00Z
```

Every change is recorded as an event on the resource (`Applied: Cloudflare ranges added 131.0.72.0/22`).

### Installing the operator

```yaml
# kustomization.yaml
namespace: traefik-real-ip
resources:
  - github.com/darki73/traefik-real-ip//deploy?ref=v0.2.0
```

`deploy/` contains the CRD, the operator (two replicas with leader election) and its RBAC. Grant it the
namespaces holding `RealIpMiddleware` resources with a RoleBinding to the ClusterRole
`traefik-real-ip-operator` ([examples/kubernetes/grant.yaml](examples/kubernetes/grant.yaml)). Until the grant
exists, the operator reports the missing permissions in its log and on `/readyz`.

| Flag | Default | |
|---|---|---|
| `--watch-namespace` | all namespaces | Manage resources in one namespace only. |
| `--refresh` | `6h` | How often Cloudflare's list is fetched. |
| `--resync` | `1h` | How often every resource is re-applied. |
| `--source-url` | Cloudflare's API | Where the list is fetched from. |
| `--listen` | `0.0.0.0:9090` | `/metrics`, `/healthz`, `/readyz`. |

Metrics are prefixed `traefik_real_ip_operator_`: `leader`, `permissions_ok`, `cloudflare_ranges{family}`,
`cloudflare_last_success_timestamp_seconds`, `cloudflare_fetch_failures_total`, `cloudflare_rejected_total`,
`middleware_ready{resource}`, `middleware_changes_total{resource}`, `middleware_refused_total{resource}`.
Alert rules: [examples/monitoring/prometheusrule.yaml](examples/monitoring/prometheusrule.yaml).

## Development

```sh
cargo test                                                    # unit and architecture tests
cargo build --profile plugin -p traefik-real-ip --target wasm32-unknown-unknown
sh tests/e2e/plugin/run.sh target/wasm32-unknown-unknown/plugin/traefik_real_ip.wasm
cargo build -p traefik-real-ip-operator
sh tests/e2e/operator/run.sh target/debug/traefik-real-ip-operator
```

The plugin test runs the built plugin in a real Traefik (Docker) in front of `traefik/whoami`. The operator
test runs the operator against a kind cluster with Traefik's Middleware CRD and a stand-in for Cloudflare's
API, and covers updates, refused changes, source outages, restarts, conflicts, invalid specs and garbage
collection.

Layout (hexagonal; `tests/architecture.rs` in each crate enforces the boundaries):

- `plugin/src/domain`: networks, address parsing, the decision. `config.rs`, `app.rs`, `ports.rs`;
  `adapters/http_wasm.rs` is the [http-wasm](https://http-wasm.io) binding Traefik implements.
- `operator/src/domain`: range validation, the update plan, leader election, backoff. `app.rs`, `ports.rs`,
  `runtime.rs`; `adapters/` holds Cloudflare, Kubernetes (CRD, controller, Middleware, events, access check),
  the Lease elector and metrics. `main.rs` wires them.

## Licence

MIT
