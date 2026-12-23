//! The tool's two processes, told and heard in lines of JSON.

use serde::de::DeserializeOwned;
use serde::Serialize;
use std::io::{BufRead, BufReader, Write};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};

use crate::Result;

/// A part of the tool in a process of its own; it ends with this value.
pub struct Child {
    process: std::process::Child,
    ears: ChildStdin,
    mouth: BufReader<ChildStdout>,
}

impl Child {
    pub fn start(arguments: &[&str]) -> Result<Self> {
        let mut process = Command::new(std::env::current_exe()?)
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let ears = process.stdin.take().ok_or("no stdin")?;
        let mouth = BufReader::new(process.stdout.take().ok_or("no stdout")?);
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

    /// Wait for the next thing it says.
    pub fn hear<T: DeserializeOwned>(&mut self) -> Result<T> {
        let mut line = String::new();
        if self.mouth.read_line(&mut line)? == 0 {
            return Err(format!("a process ended early: {}", self.process.wait()?).into());
        }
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
    println!("{}", serde_json::to_string(what)?);
    Ok(())
}

/// In a child: what the tool tells it, without waiting. The channel closes
/// when the tool is gone.
pub fn commands<T: DeserializeOwned + Send + 'static>() -> Receiver<T> {
    let (send, receive) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(std::result::Result::ok) {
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
