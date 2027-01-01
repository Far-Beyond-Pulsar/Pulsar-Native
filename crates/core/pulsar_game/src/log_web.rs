//! A game's log in a browser: the page's console. A browser gives no thread to
//! write from, and `tracing_appender`, which `log.rs` writes with, does not
//! compile for one.

use std::io::Write;

use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = log)]
    fn print(line: &str);
}

pub use crate::log_sinks::{add_sink, LogSink};

/// One entry of the log, printed when it is complete.
struct Entry(Vec<u8>);

impl Write for Entry {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            // A sink that cannot take it does not keep it from the console.
            let _ = crate::log_sinks::Sinks.write_all(&self.0);
            print(String::from_utf8_lossy(&self.0).trim_end());
        }
    }
}

/// Nothing to end: no line waits here.
#[must_use = "the log ends when this is dropped"]
pub struct LogGuard(());

/// Send the log of this program to the page's console. The `main` of every
/// game calls this first.
pub fn start() -> LogGuard {
    // Reading the time through `std` panics in a browser.
    tracing_subscriber::fmt()
        .with_env_filter("info,psgc=warn")
        .without_time()
        .with_ansi(false)
        .with_writer(|| Entry(Vec::new()))
        .init();
    LogGuard(())
}
