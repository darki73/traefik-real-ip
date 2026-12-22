//! What the plugin needs from its host.

/// The request being handled.
pub trait Request {
    /// The connection's remote address, e.g. `1.2.3.4:5678`.
    fn source_addr(&self) -> String;
    /// All values of a request header, in order.
    fn header_values(&self, name: &str) -> Vec<String>;
    /// Replaces all values of a request header with one value.
    fn set_header(&mut self, name: &str, value: &str);
    /// Removes a request header.
    fn remove_header(&mut self, name: &str);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

pub trait Log {
    fn enabled(&self, level: Level) -> bool;
    fn log(&self, level: Level, message: &str);
}
