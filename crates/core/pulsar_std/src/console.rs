//! What a running game prints, on its way to standard output.
//!
//! A print node runs on the game's tick. If it wrote the line itself, the tick
//! would stand still for as long as whatever takes the output does: a full
//! pipe, a busy disk. A program that runs a game calls [`start`]; from then on
//! a print only hands its line to a thread of its own, which writes the lines
//! in the order they came. When that thread falls `LINES` behind, further
//! lines are dropped and the game goes on.
//!
//! Without [`start`] a line is written where it is printed. That is what a
//! Play-in-Editor library does: it is unloaded when the game stops, so no
//! thread may still be running its code.

use std::fmt::Arguments;
use std::sync::{Arc, Mutex, PoisonError};

/// What runs before the process is ended from inside the game.
type Hook = Arc<dyn Fn() + Send + Sync>;

static HOOKS: Mutex<Vec<Hook>> = Mutex::new(Vec::new());

/// Run `hook` when a node is about to end the process ([`flush_before_end`]):
/// for whoever else holds back output that a thread has yet to write. The
/// hook must return within a bounded time.
pub fn on_flush(hook: impl Fn() + Send + Sync + 'static) {
    let mut hooks = HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
    hooks.push(Arc::new(hook));
}

/// Give the printed lines that still wait to be written a second at most to
/// get out.
pub fn flush() {
    #[cfg(not(target_family = "wasm"))]
    threaded::flush();
}

/// Give what still waits to be written a bounded time to get out. For the
/// nodes that end the process, which drops nothing.
pub fn flush_before_end() {
    flush();
    let hooks = HOOKS.lock().unwrap_or_else(PoisonError::into_inner).clone();
    for hook in hooks {
        hook();
    }
}

/// Print one line of a game's output, as it is given.
pub(crate) fn print_line(line: Arguments<'_>) {
    #[cfg(not(target_family = "wasm"))]
    if threaded::hand_over(line) {
        return;
    }
    // The print is the feature: a game's own output goes to stdout.
    // style: allow println - nothing was started to write it elsewhere
    println!("{line}");
}

/// A browser has one thread and no pipe to wait for.
#[cfg(target_family = "wasm")]
#[must_use = "printing is direct again when this is dropped"]
pub struct Printing(());

/// Nothing to do in a browser: see [`Printing`].
#[cfg(target_family = "wasm")]
pub fn start() -> Printing {
    Printing(())
}

#[cfg(not(target_family = "wasm"))]
pub use threaded::{start, start_to, Printing};

#[cfg(not(target_family = "wasm"))]
mod threaded {
    use std::fmt::Arguments;
    use std::io::{self, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, PoisonError, RwLock};
    use std::time::{Duration, Instant};

    use tracing_appender::non_blocking::{NonBlocking, NonBlockingBuilder, WorkerGuard};

    /// How many lines may wait to be written.
    pub(super) const LINES: usize = 16_384;

    /// How long the lines that wait are given when printing ends.
    const WAIT: Duration = Duration::from_secs(1);

    static CURRENT: RwLock<Option<Arc<Printer>>> = RwLock::new(None);

    fn current() -> Option<Arc<Printer>> {
        CURRENT
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Counts the lines that have left.
    struct Counted<W>(W, Arc<AtomicUsize>);

    impl<W: Write> Write for Counted<W> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.write_all(bytes).map(|()| bytes.len())
        }

        // The writer thread hands over one line a call.
        fn write_all(&mut self, line: &[u8]) -> io::Result<()> {
            // Output that was closed takes nothing more: the line is done with.
            let _ = self.0.write_all(line);
            self.1.fetch_add(1, Ordering::Release);
            Ok(())
        }

        fn flush(&mut self) -> io::Result<()> {
            let _ = self.0.flush();
            Ok(())
        }
    }

    struct Printer {
        lines: NonBlocking,
        handed_over: AtomicUsize,
        written: Arc<AtomicUsize>,
        writer: Option<WorkerGuard>,
    }

    impl Printer {
        fn new(out: impl Write + Send + 'static) -> Self {
            let written = Arc::new(AtomicUsize::new(0));
            let (lines, writer) = NonBlockingBuilder::default()
                .lossy(true)
                .buffered_lines_limit(LINES)
                .thread_name("pulsar-print")
                .finish(Counted(out, Arc::clone(&written)));
            Self {
                lines,
                handed_over: AtomicUsize::new(0),
                written,
                writer: Some(writer),
            }
        }

        fn dropped(&self) -> usize {
            self.lines.error_counter().dropped_lines()
        }

        fn print(&self, line: Arguments<'_>) {
            self.handed_over.fetch_add(1, Ordering::Release);
            // Never waits: a line there is no room for is counted as dropped.
            let _ = self.lines.clone().write_all(format!("{line}\n").as_bytes());
        }

        /// Whether every line handed over so far was written (or dropped)
        /// within `wait`.
        fn drain(&self, wait: Duration) -> bool {
            let target = self.handed_over.load(Ordering::Acquire);
            let deadline = Instant::now() + wait;
            while self.written.load(Ordering::Acquire) + self.dropped() < target {
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            true
        }
    }

    impl Drop for Printer {
        fn drop(&mut self) {
            // Ending the writer thread is only safe once it has nothing left:
            // with lines it cannot write, `tracing_appender` reports that with
            // a `println!`, which would wait for the same output.
            if !self.drain(Duration::ZERO) {
                std::mem::forget(self.writer.take());
            }
        }
    }

    /// Printing by a thread of its own, until this is dropped. Dropping it
    /// writes the lines that still wait, for a second at most.
    #[must_use = "printing is direct again when this is dropped"]
    pub struct Printing(Option<Arc<Printer>>);

    impl Drop for Printing {
        fn drop(&mut self) {
            let Some(printer) = self.0.take() else {
                return;
            };
            printer.drain(WAIT);
            *CURRENT.write().unwrap_or_else(PoisonError::into_inner) = None;
            let dropped = printer.dropped();
            if dropped > 0 {
                tracing::warn!(
                    lines = dropped,
                    "Printed lines were written too slowly: some are missing"
                );
            }
        }
    }

    /// Print from a thread of its own from here on. Every program that runs a
    /// game and is not unloaded calls this, and keeps what it returns until the
    /// game has ended. While one is kept, another call changes nothing.
    pub fn start() -> Printing {
        start_to(io::stdout())
    }

    /// [`start`], with the lines going to `out` in place of standard output.
    pub fn start_to(out: impl Write + Send + 'static) -> Printing {
        let mut current = CURRENT.write().unwrap_or_else(PoisonError::into_inner);
        if current.is_some() {
            return Printing(None);
        }
        let printer = Arc::new(Printer::new(out));
        *current = Some(Arc::clone(&printer));
        Printing(Some(printer))
    }

    /// Whether the line went to the writer thread.
    pub(super) fn hand_over(line: Arguments<'_>) -> bool {
        let Some(printer) = current() else {
            return false;
        };
        printer.print(line);
        true
    }

    pub(super) fn flush() {
        if let Some(printer) = current() {
            printer.drain(WAIT);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::mpsc::{channel, Receiver, Sender};

        const LIMIT: Duration = Duration::from_secs(20);

        /// Takes nothing until the sender of `open` is dropped, then passes
        /// every line on.
        struct Stuck {
            open: Receiver<()>,
            taken: Sender<String>,
        }

        impl Write for Stuck {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                let _ = self.open.recv();
                let _ = self.taken.send(String::from_utf8_lossy(bytes).into_owned());
                Ok(bytes.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        fn stuck() -> (Stuck, Sender<()>, Receiver<String>) {
            let (open, opened) = channel();
            let (taken, read) = channel();
            let out = Stuck {
                open: opened,
                taken,
            };
            (out, open, read)
        }

        /// More lines than can wait are printed while nothing takes them:
        /// the printing thread goes on, waiting for them is bounded, and what
        /// gets out is in order.
        #[test]
        fn printing_never_waits_for_the_output() {
            let (out, open, read) = stuck();
            let (done, printed) = channel();
            std::thread::spawn(move || {
                let printer = Printer::new(out);
                for n in 0..2 * LINES {
                    printer.print(format_args!("{n}"));
                }
                let drained = printer.drain(Duration::from_millis(50));
                let _ = done.send((printer, drained));
            });
            let (printer, drained) = printed.recv_timeout(LIMIT).expect("a print waited");
            assert!(!drained, "nothing could be written");
            assert!(printer.dropped() > 0);

            drop(open);
            assert!(printer.drain(LIMIT));
            let numbers: Vec<usize> = read
                .try_iter()
                .map(|line| line.trim_end().parse().unwrap())
                .collect();
            assert_eq!(numbers.len() + printer.dropped(), 2 * LINES);
            assert_eq!(numbers[0], 0);
            assert!(numbers.windows(2).all(|pair| pair[0] < pair[1]));
        }

        /// The print nodes hand their lines over, with the text they always
        /// printed. The one test that touches the process's printer.
        #[test]
        fn print_nodes_keep_their_text_and_do_not_wait() {
            let (out, open, read) = stuck();
            let (done, printed) = channel();
            std::thread::spawn(move || {
                let printing = start_to(out);
                crate::print_string("a");
                crate::print_number(4.5);
                crate::print_bool(true);
                crate::println("b".to_owned());
                crate::print_formatted(
                    "{0}-{1}".to_owned(),
                    "c".to_owned(),
                    "d".to_owned(),
                    String::new(),
                );
                crate::conditional_print(true, "e".to_owned());
                crate::conditional_print(false, "no".to_owned());
                let _ = done.send(printing);
            });
            let printing = printed.recv_timeout(LIMIT).expect("a print node waited");
            drop(open);
            let next = || read.recv_timeout(LIMIT).expect("a node printed elsewhere");
            for line in [
                "[DEBUG] a\n",
                "[DEBUG] Number: 4.5\n",
                "[DEBUG] Boolean: true\n",
                "b\n",
                "[DEBUG] c-d\n",
                "[CONDITIONAL] e\n",
            ] {
                assert_eq!(next(), line);
            }
            drop(printing);
        }
    }
}
