//! The line to the director ([`super::director`]), of a server that takes
//! zones and of a gateway.
//!
//! It has a thread of its own: a server that loads a level or writes its world
//! does not listen for a while, and the director is not to take it for gone.
//! What is said while the director is not there needs no answer later: when it
//! is back it is told how things are.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use editor_task_queue::{ServiceDescription, ServiceHandle, ThreadRole};

use super::directory::Directory;
use super::links::{decode, encode, End, Event, Links};
use super::says::{DirectorSays, ServerSays};

/// How long the thread waits for something to say before it listens.
const POLL: Duration = Duration::from_millis(5);

/// What the director wants of this server, or tells it.
#[derive(Debug)]
pub(crate) enum Told {
    /// The borders and the servers, newer than the last.
    Directory(Directory),
    /// Take this zone; anything else is of the time after.
    Do(DirectorSays),
}

/// See the module doc.
pub(crate) struct Desk {
    says: Option<Sender<ServerSays>>,
    told: Receiver<Told>,
    is_there: Arc<AtomicBool>,
    thread: Option<ServiceHandle<()>>,
}

/// How things are here, for a director that comes.
struct Worker {
    links: Links,
    /// `None`: this is a gateway, of which there is nothing to say.
    address: Option<String>,
    zone: Option<u16>,
    has: bool,
    leaves: bool,
    is_there: Arc<AtomicBool>,
    version: u64,
    told: Sender<Told>,
}

impl Desk {
    /// `me` calls the director at `director`; others find this server at
    /// `address`, if it takes zones.
    pub fn open(
        me: End,
        director: &str,
        secret: &str,
        address: Option<String>,
    ) -> std::io::Result<Self> {
        let call = vec![(End::Director, director.to_owned())];
        let links = Links::new(me, secret, None, call)?;
        let (says, words) = channel();
        let (tell, told) = channel();
        let is_there = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            links,
            address,
            zone: None,
            has: false,
            leaves: false,
            is_there: Arc::clone(&is_there),
            version: 0,
            told: tell,
        };
        let description =
            ServiceDescription::new("Zone director", "multiplayer", "Zone desk", ThreadRole::Io)
                .owner("game");
        let thread = editor_task_queue::spawn_service(description, move |ctx| {
            worker.run(&words, || ctx.heartbeat());
        })?;
        Ok(Self {
            says: Some(says),
            told,
            is_there,
            thread: Some(thread),
        })
    }

    pub fn say(&self, says: ServerSays) {
        // The thread ends only with this side, or by a panic it reports.
        if let Some(thread) = &self.says {
            let _ = thread.send(says);
        }
    }

    pub fn is_there(&self) -> bool {
        self.is_there.load(Ordering::Relaxed)
    }

    /// What the director said next, if anything.
    pub fn hear(&self) -> Option<Told> {
        self.told.try_recv().ok()
    }

    /// The same, but wait for it up to `wait`.
    pub fn wait(&self, wait: Duration) -> Option<Told> {
        self.told.recv_timeout(wait).ok()
    }
}

impl Drop for Desk {
    /// What was said is sent first.
    fn drop(&mut self) {
        self.says = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Worker {
    fn run(mut self, words: &Receiver<ServerSays>, beat: impl Fn()) {
        loop {
            beat();
            let first = words.recv_timeout(POLL);
            let ends = matches!(first, Err(RecvTimeoutError::Disconnected));
            for says in first.into_iter().chain(words.try_iter()) {
                self.say(says);
            }
            let mut events = Vec::new();
            self.links.poll(&mut events);
            for event in events {
                self.hear(event);
            }
            if ends {
                return;
            }
        }
    }

    fn say(&mut self, says: ServerSays) {
        match &says {
            ServerSays::Has(zone) => (self.zone, self.has) = (Some(*zone), true),
            ServerSays::Rests { .. } => (self.zone, self.has) = (None, false),
            ServerSays::Leaves => self.leaves = true,
            _ => {}
        }
        self.pass(&says);
    }

    fn pass(&mut self, says: &ServerSays) {
        self.links.say(End::Director, encode(says).into());
    }

    fn hear(&mut self, event: Event) {
        match event {
            Event::Met(_) => {
                tracing::info!("The director is there");
                self.is_there.store(true, Ordering::Relaxed);
                let Some(address) = self.address.clone() else {
                    return;
                };
                self.pass(&ServerSays::Hello {
                    address,
                    zone: self.zone,
                    has: self.has,
                });
                if self.leaves {
                    self.pass(&ServerSays::Leaves);
                }
            }
            Event::Lost(_) => {
                self.is_there.store(false, Ordering::Relaxed);
                tracing::warn!("The director is gone; the zones go on as they are");
            }
            Event::Said(_, bytes) => match decode(&bytes) {
                Some(DirectorSays::Directory(text)) => match Directory::read(&text) {
                    Ok(directory) if directory.version() > self.version => {
                        self.version = directory.version();
                        let _ = self.told.send(Told::Directory(directory));
                    }
                    Ok(_) => {}
                    Err(error) => tracing::error!("Unreadable directory of zones: {error}"),
                },
                Some(says) => {
                    if let DirectorSays::Take(zone) = &says {
                        (self.zone, self.has) = (Some(*zone), false);
                    }
                    let _ = self.told.send(Told::Do(says));
                }
                None => tracing::error!("Unreadable word from the director"),
            },
        }
    }
}
