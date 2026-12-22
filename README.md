# traefik-real-ip

A [Traefik](https://traefik.io) middleware, written in Rust and compiled to WebAssembly, that sets
the real client IP from a header sent by trusted proxies, such as Cloudflare's `CF-Connecting-IP`.

For every request, it checks the address of the connection itself:

| Connection from | `CF-Connecting-IP` | Result |
|---|---|---|
| a trusted proxy | one valid IP | `X-Real-Ip` is set to that IP |
| a trusted proxy | missing, repeated or not an IP | request unchanged (`X-Real-Ip` stays the proxy's address) |
| anyone else | anything | `CF-Connecting-IP` is removed, so it cannot be spoofed past Traefik |

Traefik's own handling of `X-Real-Ip` and `X-Forwarded-For` for untrusted peers stays in place.

## Configuration

| Option | Default | Description |
|---|---|---|
| `trustedProxies` | (required) | Networks whose connections are trusted to name the client: CIDRs or single addresses, IPv4 and IPv6. A list or a comma-separated string. |
| `clientIpHeader` | `CF-Connecting-IP` | Header the trusted proxy puts the client address in. |
| `realIpHeader` | `X-Real-Ip` | Header the client address is written to. |
| `stripUntrusted` | `true` | Remove `clientIpHeader` from requests whose peer is not trusted. |

Unknown options are rejected, and so is an empty `trustedProxies`. A middleware with an invalid
configuration fails to build: Traefik logs the error and does not serve its routers.

Cloudflare publishes its ranges at <https://www.cloudflare.com/ips-v4> and
<https://www.cloudflare.com/ips-v6>.

## Installation

The plugin runs as a Traefik [local plugin](https://doc.traefik.io/traefik/plugins/). Each release
has a zip with `plugin.wasm` and `.traefik.yml`; unpack it to:

```
/plugins-local/src/github.com/darki73/traefik-real-ip/
├── .traefik.yml
└── plugin.wasm
```

Static configuration:

```yaml
experimental:
  localPlugins:
    real-ip:
      moduleName: github.com/darki73/traefik-real-ip
```

### Kubernetes (Traefik CRD)

```yaml
apiVersion: traefik.io/v1alpha1
kind: Middleware
metadata:
  name: real-ip
spec:
  plugin:
    real-ip:
      trustedProxies:
        - 173.245.48.0/20
        - 103.21.244.0/22
        # ... the rest of the Cloudflare ranges
        - 2400:cb00::/32
```

### File provider

```yaml
http:
  middlewares:
    real-ip:
      plugin:
        real-ip:
          trustedProxies: ["173.245.48.0/20", "2400:cb00::/32"]
```

## Building

```sh
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
# target/wasm32-unknown-unknown/release/traefik_real_ip.wasm is plugin.wasm
```

## Testing

```sh
cargo test                                  # unit and architecture tests
sh tests/e2e/run.sh target/wasm32-unknown-unknown/release/traefik_real_ip.wasm
```

The end-to-end test runs the built plugin in a real Traefik (Docker) in front of
`traefik/whoami`. `TRAEFIK_IMAGE` selects the Traefik version.

## Layout

- `src/domain`: networks, peer and client address parsing, the decision. No I/O.
- `src/config.rs`: the middleware configuration, validated into a policy.
- `src/ports.rs`, `src/app.rs`: what the plugin needs from the host, and how a decision is applied.
- `src/adapters/http_wasm.rs`: the [http-wasm](https://http-wasm.io) host binding Traefik implements.

`tests/architecture.rs` enforces these boundaries.

## Licence

MIT
