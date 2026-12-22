//! The game's end.

use std::io::BufReader;
use std::net::TcpStream;
use std::sync::mpsc::{Receiver, TryRecvError};

use crate::{receive, send, FromGame, JumpTable, ToGame, LINK};

/// The game's connection to the editor that started it.
pub struct Editor {
    stream: TcpStream,
    /// Read on a thread of its own, so a tick only looks.
    messages: Receiver<ToGame>,
}

impl Editor {
    /// Connect to the editor that started this game with hot reload on; `None`
    /// when none did, or it cannot be reached.
    pub fn connect() -> Option<Self> {
        let link = std::env::var(LINK).ok()?;
        // Not for the programs the game starts.
        std::env::remove_var(LINK);
        match Self::connect_to(&link) {
            Ok(editor) => {
                tracing::info!("Hot reload is on: the editor sends changed game code here");
                Some(editor)
            }
            Err(error) => {
                tracing::warn!("Hot reload is off: {error}");
                None
            }
        }
    }

    fn connect_to(link: &str) -> std::io::Result<Self> {
        let (address, token) = link
            .split_once(' ')
            .ok_or_else(|| std::io::Error::other(format!("{LINK} is not `address token`")))?;
        let mut stream = TcpStream::connect(address)?;
        stream.set_nodelay(true)?;
        let hello = FromGame::Hello {
            token: token.to_owned(),
            main: subsecond::aslr_reference() as u64,
        };
        send(&mut stream, &hello)?;
        let mut incoming = BufReader::new(stream.try_clone()?);
        let (sender, messages) = std::sync::mpsc::channel();
        editor_task_queue::spawn_thread(
            editor_task_queue::ThreadSpec::new(
                "hot-reload",
                editor_task_queue::ThreadRole::Service,
            )
            .owner("pulsar_hot_reload"),
            move || loop {
                match receive(&mut incoming) {
                    Ok(Some(message)) => {
                        if sender.send(message).is_err() {
                            return;
                        }
                    }
                    Ok(None) => return,
                    Err(error) => {
                        tracing::warn!("The editor's hot reload connection failed: {error}");
                        return;
                    }
                }
            },
        )?;
        Ok(Self { stream, messages })
    }

    /// The next thing the editor asks for, if there is one.
    pub fn next(&mut self) -> Option<ToGame> {
        match self.messages.try_recv() {
            Ok(message) => Some(message),
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => None,
        }
    }

    pub fn say(&mut self, message: &FromGame) {
        if let Err(error) = send(&mut self.stream, message) {
            tracing::debug!("The editor did not hear {message:?}: {error}");
        }
    }
}

/// Load the patch of `table` and run its functions from now on. Call it between
/// two ticks, so that no frame runs half on old code. Work on other threads
/// goes on with the code it started with, which stays loaded.
pub fn apply(table: JumpTable) -> Result<(), String> {
    if table.map.is_empty() {
        return Err("the patch replaces nothing".into());
    }
    let started = std::time::Instant::now();
    let functions = table.map.len();
    // SAFETY: the table comes from the editor that built this program, which
    // linked the patch against it and matched the functions by symbol; the
    // compiler gives two functions of one crate with different signatures and
    // the same name different symbols only when their paths differ, which is
    // why the editor sends no patch for a changed signature.
    unsafe { subsecond::apply_patch(table) }.map_err(|error| error.to_string())?;
    // SAFETY: read once, right after it was set.
    let table = unsafe { subsecond::get_jump_table() }.ok_or("the patch was not kept")?;
    let redirections = table
        .map
        .iter()
        .map(|(old, new)| (*old as usize, *new as usize))
        .collect();
    // SAFETY: `subsecond` made both addresses absolute, and never unloads a
    // patch.
    unsafe { pulsar_hot_code::install(redirections) };
    tracing::info!(
        functions,
        took_ms = started.elapsed().as_millis() as u64,
        "Hot reload: the changed game code is running"
    );
    Ok(())
}
