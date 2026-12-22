//! Binding to the http-wasm handler ABI (module `http_handler`), as implemented by
//! Traefik's WebAssembly plugin runtime.
//!
//! The host calls `handle_request` for every request and `handle_response` after the
//! next handler when `handle_request` asked for it. Instances are pooled by the host and
//! each handles one request at a time.

use std::sync::OnceLock;

use crate::app;
use crate::config;
use crate::domain::Policy;
use crate::ports::{Level, Log, Request};

#[link(wasm_import_module = "http_handler")]
unsafe extern "C" {
    fn get_config(buf: *mut u8, buf_limit: u32) -> u32;
    fn log_enabled(level: i32) -> u32;
    fn log(level: i32, message: *const u8, message_len: u32);
    fn get_source_addr(buf: *mut u8, buf_limit: u32) -> u32;
    fn get_header_values(
        kind: u32,
        name: *const u8,
        name_len: u32,
        buf: *mut u8,
        buf_limit: u32,
    ) -> u64;
    fn set_header_value(
        kind: u32,
        name: *const u8,
        name_len: u32,
        value: *const u8,
        value_len: u32,
    );
    fn remove_header(kind: u32, name: *const u8, name_len: u32);
}

const HEADER_KIND_REQUEST: u32 = 0;
const INITIAL_BUFFER: usize = 256;

static POLICY: OnceLock<Policy> = OnceLock::new();

fn policy() -> &'static Policy {
    POLICY.get_or_init(|| {
        let raw = read_all(|buf, limit| unsafe { get_config(buf, limit) });
        match config::parse(&raw) {
            Ok(policy) => policy,
            Err(e) => {
                HostLog.log(Level::Error, &format!("traefik-real-ip: {e}"));
                // Fails the instantiation, so Traefik reports the middleware as broken
                // instead of serving requests with a policy nobody configured.
                panic!("traefik-real-ip: {e}");
            }
        }
    })
}

/// Reads a host value that is written only when it fits; retries once with the
/// reported length.
fn read_all(mut call: impl FnMut(*mut u8, u32) -> u32) -> Vec<u8> {
    let mut buf = vec![0u8; INITIAL_BUFFER];
    let mut len = call(buf.as_mut_ptr(), buf.len() as u32) as usize;
    if len > buf.len() {
        buf.resize(len, 0);
        len = call(buf.as_mut_ptr(), buf.len() as u32) as usize;
    }
    buf.truncate(len.min(buf.len()));
    buf
}

struct HostRequest;

impl Request for HostRequest {
    fn source_addr(&self) -> String {
        let raw = read_all(|buf, limit| unsafe { get_source_addr(buf, limit) });
        String::from_utf8_lossy(&raw).into_owned()
    }

    fn header_values(&self, name: &str) -> Vec<String> {
        let call = |buf: *mut u8, limit: u32| unsafe {
            get_header_values(
                HEADER_KIND_REQUEST,
                name.as_ptr(),
                name.len() as u32,
                buf,
                limit,
            )
        };
        let mut buf = vec![0u8; INITIAL_BUFFER];
        let mut count_len = call(buf.as_mut_ptr(), buf.len() as u32);
        let mut len = (count_len & 0xffff_ffff) as usize;
        if len > buf.len() {
            buf.resize(len, 0);
            count_len = call(buf.as_mut_ptr(), buf.len() as u32);
            len = (count_len & 0xffff_ffff) as usize;
        }
        if count_len >> 32 == 0 || len > buf.len() {
            return Vec::new();
        }
        buf[..len]
            .split(|b| *b == 0)
            .take((count_len >> 32) as usize)
            .map(|v| String::from_utf8_lossy(v).into_owned())
            .collect()
    }

    fn set_header(&mut self, name: &str, value: &str) {
        unsafe {
            set_header_value(
                HEADER_KIND_REQUEST,
                name.as_ptr(),
                name.len() as u32,
                value.as_ptr(),
                value.len() as u32,
            );
        }
    }

    fn remove_header(&mut self, name: &str) {
        unsafe { remove_header(HEADER_KIND_REQUEST, name.as_ptr(), name.len() as u32) }
    }
}

struct HostLog;

fn level(level: Level) -> i32 {
    match level {
        Level::Debug => -1,
        Level::Info => 0,
        Level::Warn => 1,
        Level::Error => 2,
    }
}

impl Log for HostLog {
    fn enabled(&self, l: Level) -> bool {
        unsafe { log_enabled(level(l)) == 1 }
    }

    fn log(&self, l: Level, message: &str) {
        unsafe { log(level(l), message.as_ptr(), message.len() as u32) }
    }
}

/// Runs when the host instantiates the module: validates the configuration early.
#[unsafe(no_mangle)]
pub extern "C" fn _initialize() {
    policy();
}

#[unsafe(no_mangle)]
pub extern "C" fn handle_request() -> u64 {
    app::handle(policy(), &mut HostRequest, &HostLog);
    1 // continue to the next handler; no response callback needed
}

#[unsafe(no_mangle)]
pub extern "C" fn handle_response(_req_ctx: u32, _is_error: u32) {}
