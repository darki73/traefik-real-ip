//! Traefik WebAssembly middleware that sets the real client IP from a header sent by
//! trusted proxies (for example Cloudflare's `CF-Connecting-IP`).
//!
//! Layers: `domain` (pure rules), `config` and `json` (configuration to policy), `ports`
//! (what the plugin needs from its host), `app` (applies a decision to a request),
//! `adapters` (the http-wasm host binding, WebAssembly only).

pub mod app;
pub mod config;
pub mod domain;
mod json;
pub mod ports;

#[cfg(target_arch = "wasm32")]
mod adapters;
