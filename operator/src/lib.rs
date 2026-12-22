//! Keeps traefik-real-ip Middlewares on the current trusted proxy ranges.
//!
//! Layers: `domain` (pure rules), `ports` (what the operator needs), `app` (use cases),
//! `adapters` (Cloudflare, Kubernetes, leases, metrics), `runtime` (loops). `main.rs` wires them.

pub mod adapters;
pub mod app;
pub mod domain;
pub mod ports;
pub mod runtime;
