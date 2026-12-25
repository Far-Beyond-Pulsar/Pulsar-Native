//! The connection to the tool that started the editor. Reading and writing
//! each have their own thread; neither is the UI's.

use std::io::BufReader;
use std::net::TcpStream;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use editor_task_queue::{ServiceDescription, ThreadRole};
use live_edit_link::{LINK, State, ToEditor, ToTool, VERSION, receive, send};

const PATIENCE: Duration = Duration::from_secs(2);

/// What the tool said last.
#[derive(Clone, Default)]
pub(crate) struct Heard {
    /// Higher at every message.
    pub number: u64,
    /// `None` before the first message, and once the tool is gone.
    pub state: Option<State>,
    /// Why the editor did not end, and at which message that was said.
    pub refused: Option<(u64, String)>,
}

pub(crate) struct Link {
    heard: Arc<Mutex<Heard>>,
    say: Sender<ToTool>,
}

impl Link {
    pub fn heard(&self) -> Heard {
        lock(&self.heard).clone()
    }

    pub fn number(&self) -> u64 {
        lock(&self.heard).number
    }

    pub fn say(&self, message: ToTool) {
        // Nobody listens once the tool is gone.
        let _ = self.say.send(message);
    }
}

/// The connection, made at the first call; `None` in an editor that `just live`
/// did not start.
pub(crate) fn link() -> Option<&'static Link> {
    static CONNECTION: OnceLock<Option<Link>> = OnceLock::new();
    CONNECTION.get_or_init(connect).as_ref()
}

fn connect() -> Option<Link> {
    let value = std::env::var(LINK).ok()?;
    let (address, token) = value.split_once(' ')?;
    let (address, token) = (address.to_owned(), token.to_owned());
    let heard = Arc::new(Mutex::new(Heard::default()));
    let (say, said) = channel();
    let theirs = heard.clone();
    let description =
        ServiceDescription::new("Live edits", "live_edit", "Live edit link", ThreadRole::Io);
    // It waits for the tool, which says nothing while nothing changes.
    let started = editor_task_queue::spawn_service(
        ServiceDescription {
            heartbeat: None,
            ..description
        },
        move |_| {
            if let Err(error) = listen(&address, token, said, &theirs) {
                tracing::warn!("Live edits are not shown: {error}");
            }
            let mut heard = lock(&theirs);
            heard.number += 1;
            heard.state = None;
        },
    );
    match started {
        Ok(_) => Some(Link { heard, say }),
        Err(error) => {
            tracing::warn!("Live edits are not shown: {error}");
            None
        }
    }
}

/// Take what the tool says until it is gone.
fn listen(
    address: &str,
    token: String,
    said: Receiver<ToTool>,
    heard: &Mutex<Heard>,
) -> std::io::Result<()> {
    let mut to = TcpStream::connect(address)?;
    to.set_write_timeout(Some(PATIENCE))?;
    let hello = ToTool::Hello {
        token,
        version: VERSION,
    };
    send(&mut to, &hello)?;
    let mut from = BufReader::new(to.try_clone()?);
    let writer = editor_task_queue::ThreadSpec::new("Live edit send", ThreadRole::Io);
    // Ends with the sender, which the link holds, or with the connection.
    editor_task_queue::threads::spawn_thread(writer, move || {
        for message in said {
            if send(&mut to, &message).is_err() {
                break;
            }
        }
    })?;
    while let Some(message) = receive(&mut from)? {
        let mut heard = lock(heard);
        heard.number += 1;
        match message {
            ToEditor::State(state) => heard.state = Some(state),
            ToEditor::RestartRefused(why) => heard.refused = Some((heard.number, why)),
        }
    }
    Ok(())
}

fn lock(heard: &Mutex<Heard>) -> std::sync::MutexGuard<'_, Heard> {
    heard.lock().unwrap_or_else(PoisonError::into_inner)
}
