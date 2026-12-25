//! The editor's side of the connection: it shows what became of the edits, and
//! asks for them to go in. One connection for each editor that is started.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher as _, Hasher as _};
use std::io::BufReader;
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::Result;
use live_edit_link::{Phase, State, ToEditor, ToTool, VERSION, receive, send};
use tracing::warn;

use crate::Event;

/// How long the editor gets to take a message.
const PATIENCE: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Shared {
    stream: Option<TcpStream>,
    /// What an editor that connects is told first.
    state: State,
    /// The editor was there and went, or is not understood.
    is_lost: bool,
}

pub struct Remote {
    shared: Arc<Mutex<Shared>>,
    /// `"<address> <token>"`, for the editor's environment.
    pub link: String,
}

impl Remote {
    /// Wait for the editor that is about to start. What it asks goes to `events`.
    pub fn listen(events: Sender<Event>, on_save: bool) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        // The standard library's hashers are seeded from the system's randomness.
        let random = || RandomState::new().build_hasher().finish();
        let token = format!("{:016x}{:016x}", random(), random());
        let link = format!("{} {token}", listener.local_addr()?);
        let shared = Arc::new(Mutex::new(Shared {
            state: State {
                phase: Phase::Preparing,
                on_save,
                ..State::default()
            },
            ..Shared::default()
        }));
        let theirs = shared.clone();
        std::thread::spawn(move || serve(&listener, &token, &theirs, &events));
        Ok(Self { shared, link })
    }

    /// Show `state`, now or when the editor connects.
    pub fn show(&self, mut state: State) {
        state.cut();
        let mut shared = lock(&self.shared);
        shared.state = state.clone();
        tell(&mut shared, &ToEditor::State(state));
    }

    /// Whether nobody can ask for what waits any more. An editor that did not
    /// connect yet still can.
    pub fn is_lost(&self) -> bool {
        lock(&self.shared).is_lost
    }

    pub fn refused(&self, why: String) {
        tell(&mut lock(&self.shared), &ToEditor::RestartRefused(why));
    }
}

fn lock(shared: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn tell(shared: &mut Shared, message: &ToEditor) {
    let Some(stream) = &mut shared.stream else {
        return;
    };
    if let Err(error) = send(stream, message) {
        warn!("the editor's Reload Code button is not told any more: {error}");
        shared.stream = None;
        shared.is_lost = true;
    }
}

/// Take the first connection that knows the token. The listener is closed then:
/// what the editor starts inherits the variable, and is refused.
fn serve(listener: &TcpListener, token: &str, shared: &Mutex<Shared>, events: &Sender<Event>) {
    let accepted = listener
        .incoming()
        .map_while(Result::ok)
        .find_map(|stream| {
            stream.set_read_timeout(Some(PATIENCE)).ok()?;
            stream.set_write_timeout(Some(PATIENCE)).ok()?;
            let mut from = BufReader::new(stream.try_clone().ok()?);
            match receive(&mut from).ok()?? {
                ToTool::Hello {
                    token: theirs,
                    version,
                } if theirs == token => {
                    if version != VERSION {
                        warn!(
                            "The editor's Reload Code button speaks version {version}, this tool \
                         {VERSION}: start `just live` again. The terminal goes on working"
                        );
                        lock(shared).is_lost = true;
                        return None;
                    }
                    // Of the one that reads: on Windows each clone has its own limit.
                    from.get_ref().set_read_timeout(None).ok()?;
                    Some((stream, from))
                }
                _ => None,
            }
        });
    let Some((stream, mut from)) = accepted else {
        return;
    };
    {
        let mut shared = lock(shared);
        let state = shared.state.clone();
        shared.stream = Some(stream);
        tell(&mut shared, &ToEditor::State(state));
    }
    while let Ok(Some(message)) = receive(&mut from) {
        let event = match message {
            ToTool::Apply => Event::Apply,
            ToTool::OnSave(on) => Event::OnSave(on),
            ToTool::Restart => Event::Again,
            ToTool::Hello { .. } => continue,
        };
        if events.send(event).is_err() {
            break;
        }
    }
    let mut shared = lock(shared);
    shared.stream = None;
    shared.is_lost = true;
}
