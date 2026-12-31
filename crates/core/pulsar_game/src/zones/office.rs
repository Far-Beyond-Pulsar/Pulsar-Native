//! The director at work ([`super::director`]): its connections, its store and
//! the time.
//!
//! What it decides is kept before anyone is told of it, so one that starts
//! again knows all that anyone may go by. Its store has one writer, as every
//! store: a second director of a world is refused.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use pulsar_world_store::{Batch, Store, StoreError};

use super::director::Director;
use super::directory::Directory;
use super::links::{decode, encode, End, Event, Links};
use super::says::{DirectorSays, GatewayLoad, ServerId, ServerSays};
use super::world::Rules;
use super::MapError;
use crate::clock::Instant;

/// What the director keeps, in its store.
const DIRECTORY: &str = "director/directory";

/// Why there is no director, or it cannot go on.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OfficeError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("what the director kept cannot be read: {0}")]
    Kept(#[from] MapError),
}

/// See the module doc.
pub(crate) struct Office {
    links: Links,
    store: Box<dyn Store>,
    director: Director,
    began: Instant,
    /// Those that are there, with what each said last.
    gateways: BTreeMap<u8, GatewayLoad>,
    /// Not said yet, for it is not kept: a directory, then to whom what.
    unsaid: Option<Unsaid>,
    /// When that failed last.
    failed: Option<Instant>,
}

struct Unsaid {
    directory: Option<String>,
    says: Vec<(ServerId, DirectorSays)>,
}

/// How long after a write that failed the next is tried.
const AGAIN: std::time::Duration = std::time::Duration::from_secs(1);

impl Office {
    /// Direct the world in `store`, or a new one in which servers see `border`
    /// metres across an edge. The others call `links`.
    pub fn open(
        links: Links,
        mut store: Box<dyn Store>,
        border: f64,
        rules: Rules,
    ) -> Result<Self, OfficeError> {
        let kept = store.get(DIRECTORY)?;
        let known = kept.is_some();
        let mut directory = match kept {
            Some(text) => Directory::read(&String::from_utf8_lossy(&text))?,
            None => Directory::new(uuid::Uuid::new_v4().to_string(), border),
        };
        directory.set_border(border);
        let zones = directory.map()?.zones().count();
        tracing::info!(place = store.place(), known, zones, "The director");
        Ok(Self {
            links,
            store,
            director: Director::new(directory, rules, 0),
            began: Instant::now(),
            gateways: BTreeMap::new(),
            unsaid: None,
            failed: None,
        })
    }

    pub fn director(&self) -> &Director {
        &self.director
    }

    /// How many were refused because they run another version, or are no servers
    /// of this world.
    pub fn refused(&self) -> u64 {
        self.links.refused.load(Ordering::Relaxed)
    }

    pub fn gateways(&self) -> &BTreeMap<u8, GatewayLoad> {
        &self.gateways
    }

    /// Hear the servers, decide, and tell them.
    pub fn step(&mut self) -> Result<(), OfficeError> {
        let mut events = Vec::new();
        self.links.poll(&mut events);
        let now = self.began.elapsed().as_millis() as u64;
        for event in events {
            self.hear(event, now);
        }
        // One thing after the other: what follows may depend on it.
        if self.unsaid.is_none() {
            self.director.step(now);
            let (directory, says) = self.director.take_says();
            if directory.is_some() || !says.is_empty() {
                self.unsaid = Some(Unsaid { directory, says });
            }
        }
        self.tell()
    }

    fn hear(&mut self, event: Event, now: u64) {
        match event {
            Event::Met(End::Gateway(gateway)) => {
                self.gateways.insert(gateway, GatewayLoad::default());
                // The one that is not kept yet comes when it is.
                if self.unsaid.is_none() {
                    let text = self.director.directory().write();
                    self.say(End::Gateway(gateway), &DirectorSays::Directory(text));
                }
            }
            Event::Lost(End::Gateway(gateway)) => {
                self.gateways.remove(&gateway);
            }
            Event::Lost(End::Host(server)) => self.director.lost(server),
            Event::Said(End::Host(server), bytes) => match decode(&bytes) {
                Some(says) => self.director.hear(server, says, now),
                None => tracing::error!(server, "Unreadable word from a server"),
            },
            Event::Said(End::Gateway(gateway), bytes) => match decode(&bytes) {
                Some(ServerSays::Gateway(load)) => {
                    self.gateways.insert(gateway, load);
                }
                _ => tracing::error!(gateway, "Unreadable word from a gateway"),
            },
            Event::Met(_) | Event::Lost(_) | Event::Said(..) => {}
        }
    }

    fn say(&mut self, to: End, says: &DirectorSays) {
        self.links.say(to, encode(says).into());
    }

    fn tell(&mut self) -> Result<(), OfficeError> {
        let waits = self.failed.is_some_and(|failed| failed.elapsed() < AGAIN);
        let Some(unsaid) = self.unsaid.take_if(|_| !waits) else {
            return Ok(());
        };
        if let Some(text) = &unsaid.directory {
            let values = [(DIRECTORY.to_owned(), Some(text.clone().into_bytes()))];
            let batch = Batch {
                clear: Vec::new(),
                values: values.into(),
            };
            match self.store.commit(&batch) {
                Ok(()) => self.failed = None,
                Err(error @ StoreError::Taken(_)) => return Err(error.into()),
                Err(error) => {
                    tracing::error!("What was decided is not kept, so nobody is told: {error}");
                    self.failed = Some(Instant::now());
                    self.unsaid = Some(unsaid);
                    return Ok(());
                }
            }
            let says: Arc<[u8]> = encode(&DirectorSays::Directory(text.clone())).into();
            let gateways = self.gateways.keys().map(|gateway| End::Gateway(*gateway));
            let servers = self.director.servers().map(End::Host);
            for to in gateways.chain(servers) {
                self.links.say(to, Arc::clone(&says));
            }
        }
        for (server, says) in unsaid.says {
            self.say(End::Host(server), &says);
        }
        Ok(())
    }
}
