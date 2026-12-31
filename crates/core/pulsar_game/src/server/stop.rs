//! How a server is told to stop.
//!
//! By a signal (Ctrl+C, a terminate signal), or with `--stdin` by a line on
//! its standard input. The line is for whoever started it and can send it no
//! signal: Windows has none that ends a program cleanly from outside its
//! console. It has to be asked for, because a program in the background of a
//! terminal is halted when it reads, and one in a script would read the script.

use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The line that stops it.
const STOP: &str = "stop";

/// Set when the process is told to stop. Told a second time, it ends at once:
/// a tick may never end.
pub(super) fn stop_signal(stdin: bool) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        let again = signal_hook::flag::register_conditional_shutdown(signal, 1, stop.clone());
        let first = signal_hook::flag::register(signal, stop.clone());
        if let Err(error) = again.and(first) {
            tracing::warn!(signal, "The server cannot be stopped cleanly: {error}");
        }
    }
    if stdin {
        let told = Arc::clone(&stop);
        // It waits in a read that nothing ends, so the process ends it.
        let listener =
            editor_task_queue::ThreadSpec::new("server stop", editor_task_queue::ThreadRole::Io)
                .owner("pulsar_game");
        let listening = editor_task_queue::spawn_thread(listener, move || {
            listen(std::io::stdin().lock(), &told, || std::process::exit(1));
        });
        if let Err(error) = listening {
            tracing::warn!("--stdin: the server cannot be stopped by it: {error}");
        }
    }
    stop
}

/// Set `stop` at the first line that says so, and call `again` at each one
/// after `stop` was set. The end of the input stops nothing: who started the
/// server may end before it.
fn listen(input: impl BufRead, stop: &AtomicBool, mut again: impl FnMut()) {
    for line in input.split(b'\n') {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                tracing::warn!("--stdin: no longer heard: {error}");
                return;
            }
        };
        if line.trim_ascii() != STOP.as_bytes() {
            tracing::warn!("--stdin: only `{STOP}` is known");
        } else if stop.swap(true, Ordering::Relaxed) {
            again();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(input: &[u8]) -> (bool, usize) {
        let (stop, mut again) = (AtomicBool::new(false), 0);
        listen(input, &stop, || again += 1);
        (stop.into_inner(), again)
    }

    #[test]
    fn only_a_line_that_says_stop_stops_it() {
        assert_eq!(heard(b""), (false, 0), "the end of the input");
        assert_eq!(heard(b"\nstatus\nstopping\n\xff\n"), (false, 0));
        assert_eq!(heard(b"status\nstop\n"), (true, 0));
        assert_eq!(heard(b"stop\r\n"), (true, 0), "as Windows ends a line");
        assert_eq!(heard(b"stop"), (true, 0), "the last line");
    }

    #[test]
    fn told_again_it_ends_at_once() {
        assert_eq!(heard(b"stop\nstop\n"), (true, 1));
    }
}
