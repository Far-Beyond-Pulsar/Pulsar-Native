//! The tool's two processes, told and heard in lines of JSON.

use serde::de::DeserializeOwned;
use serde::Serialize;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::Duration;

use crate::Result;

/// A part of the tool in a process of its own; it ends with this value.
pub struct Child {
    process: std::process::Child,
    ears: ChildStdin,
    mouth: Receiver<String>,
}

/// Before what a child says: what it logs goes to the same place.
const SAYS: &str = "net_bots says ";

/// Tell apart what a child says and what it logs, so that it never waits for
/// someone to read it.
fn listen(mouth: ChildStdout) -> Receiver<String> {
    let (send, receive) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(mouth).lines().map_while(io::Result::ok) {
            match line.strip_prefix(SAYS) {
                // Its owner may be gone: it still must be able to log.
                Some(said) => drop(send.send(said.to_owned())),
                None => eprintln!("{line}"),
            }
        }
    });
    receive
}

impl Child {
    pub fn start(arguments: &[&str]) -> Result<Self> {
        let log = std::env::var("RUST_LOG");
        let mut process = Command::new(std::env::current_exe()?)
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .env("RUST_LOG", log.unwrap_or_else(|_| "warn".to_owned()))
            .spawn()?;
        let ears = process.stdin.take().ok_or("no stdin")?;
        let mouth = listen(process.stdout.take().ok_or("no stdout")?);
        Ok(Self {
            process,
            ears,
            mouth,
        })
    }

    pub fn tell(&mut self, command: &impl Serialize) -> Result<()> {
        writeln!(self.ears, "{}", serde_json::to_string(command)?)?;
        Ok(self.ears.flush()?)
    }

    /// The next thing it says within `most`.
    pub fn hear_within<T: DeserializeOwned>(&mut self, most: Duration) -> Result<Option<T>> {
        match self.mouth.recv_timeout(most) {
            Ok(line) => Ok(Some(serde_json::from_str(&line)?)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => self.hear(),
        }
    }

    /// Wait for the next thing it says.
    pub fn hear<T: DeserializeOwned>(&mut self) -> Result<T> {
        let Ok(line) = self.mouth.recv() else {
            return Err(format!("a process ended early: {}", self.process.wait()?).into());
        };
        Ok(serde_json::from_str(&line)?)
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        // Nothing to save there: it may have ended by itself.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// In a child: say something to the tool.
pub fn say(what: &impl Serialize) -> Result<()> {
    println!("{SAYS}{}", serde_json::to_string(what)?);
    Ok(())
}

/// In a child: what the tool tells it, without waiting. The channel closes
/// when the tool is gone.
pub fn commands<T: DeserializeOwned + Send + 'static>() -> Receiver<T> {
    let (send, receive) = channel();
    std::thread::spawn(move || {
        for line in io::stdin().lines().map_while(std::result::Result::ok) {
            match serde_json::from_str(&line) {
                Ok(command) => {
                    if send.send(command).is_err() {
                        return;
                    }
                }
                Err(error) => eprintln!("unreadable command: {error}"),
            }
        }
    });
    receive
}
