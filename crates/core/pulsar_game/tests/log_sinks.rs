//! A game's own code sends the log where it wants, with no editor.
//! Alone in its program: the log is set up once for a process.

use std::io::Write;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

struct Lines(Sender<String>);

impl Write for Lines {
    fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
        let _ = self.0.send(String::from_utf8_lossy(line).into_owned());
        Ok(line.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The first line with `text` in it.
fn heard(lines: &Receiver<String>, text: &str) -> String {
    loop {
        let line = lines
            .recv_timeout(Duration::from_secs(10))
            .expect("the line gets to the sink");
        if line.contains(text) {
            return line;
        }
    }
}

#[test]
fn an_added_sink_gets_the_log_until_it_is_removed() {
    // Added before the log starts, and after.
    let (tell, early) = channel();
    let first = pulsar_game::log::add_sink(Lines(tell));
    let log = pulsar_game::log::start();
    let (tell, late) = channel();
    let second = pulsar_game::log::add_sink(Lines(tell));

    tracing::info!(coins = 3, "one");
    assert!(heard(&early, "one").contains("coins=3"));
    heard(&late, "one");

    drop(first);
    tracing::info!("two");
    heard(&late, "two");
    drop(second);
    drop(log);
    assert!(early.try_iter().all(|line| !line.contains("two")));
}
