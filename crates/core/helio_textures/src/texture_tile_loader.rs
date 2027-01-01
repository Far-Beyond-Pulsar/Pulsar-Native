//! The tile loader: the one service thread that reads tiles' bytes, so the frame thread never
//! does ([`crate::texture_tiles`]).
//!
//! A [`TileDevice`](crate::texture_tiles::TileDevice) sends it [`Request`]s and collects the
//! [`Done`]s from its [`Outbox`]. It bounds how many it has in flight; the loader bounds nothing.
//! The thread is a `helio_tasks` service: in the editor a persistent task ("Texture tile reads"),
//! in a game a named thread. It logs nothing per tile.

use crate::clock::Instant;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use pulsar_scenedb::gpu::tile_pool::TileLayout;

use crate::texture_tiles::{BlockFormat, TileSource, micro_page, tile_page};

/// Which page of a texture is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    /// The tail: every level too small for tiles of its own.
    Micro,
    Tile {
        mip: u32,
        tx: u32,
        ty: u32,
    },
}

/// What a read is for: the page-table word it fills, and the texture that asked (its base, and
/// the serial that tells it from a later texture at the same base).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ticket {
    pub word: u32,
    pub base: u32,
    pub serial: u64,
    pub page: Page,
}

/// A finished read.
pub(crate) struct Done {
    pub ticket: Ticket,
    /// `None` when the request was dropped unread (the loader stopped): ask again.
    pub bytes: Option<Result<Vec<u8>, String>>,
}

/// Where finished reads arrive, one per device.
#[derive(Default)]
pub(crate) struct Outbox {
    done: Mutex<Vec<Done>>,
    arrived: Condvar,
}

impl Outbox {
    fn push(&self, done: Done) {
        if let Ok(mut queue) = self.done.lock() {
            queue.push(done);
            self.arrived.notify_all();
        }
    }

    pub fn take(&self) -> Vec<Done> {
        self.done
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default()
    }

    /// Waits until `count` reads have arrived and not been taken, or `deadline`.
    pub fn wait_for(&self, count: usize, deadline: Instant) {
        let Ok(mut queue) = self.done.lock() else {
            return;
        };
        while queue.len() < count {
            let left = deadline.saturating_duration_since(Instant::now());
            if left == Duration::ZERO {
                return;
            }
            let Ok((next, _)) = self.arrived.wait_timeout(queue, left) else {
                return;
            };
            queue = next;
        }
    }
}

/// One page to read. Dropped unread, it reports itself so, and its device's count of reads in
/// flight stays true.
pub(crate) struct Request {
    pub source: Arc<dyn TileSource>,
    pub block: BlockFormat,
    pub layout: TileLayout,
    pub ticket: Ticket,
    pub outbox: Option<Arc<Outbox>>,
}

impl Request {
    fn run(mut self) {
        let bytes = match self.ticket.page {
            Page::Micro => micro_page(self.source.reader(), self.block, &self.layout),
            Page::Tile { mip, tx, ty } => {
                tile_page(self.source.reader(), self.block, &self.layout, mip, tx, ty)
            }
        };
        if let Some(outbox) = self.outbox.take() {
            outbox.push(Done {
                ticket: self.ticket,
                bytes: Some(bytes),
            });
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        if let Some(outbox) = self.outbox.take() {
            outbox.push(Done {
                ticket: self.ticket,
                bytes: None,
            });
        }
    }
}

/// Queues `request` on the loader, starting it on first use (or after it was stopped). A request
/// that cannot be queued is dropped, which reports it unread.
pub(crate) fn submit(request: Request) {
    static SENDER: Mutex<Option<Sender<Request>>> = Mutex::new(None);
    let Ok(mut sender) = SENDER.lock() else {
        return;
    };
    let request = match sender.as_ref() {
        Some(running) => match running.send(request) {
            Ok(()) => return,
            Err(error) => error.0,
        },
        None => request,
    };
    let (send, receive) = channel();
    match start(receive) {
        Ok(()) => {
            let _ = send.send(request);
            *sender = Some(send);
        }
        Err(error) => tracing::warn!("the texture tile loader could not start: {error}"),
    }
}

fn start(requests: Receiver<Request>) -> std::io::Result<()> {
    let spec = helio_tasks::ServiceSpec::new("Texture tile reads", "texture-tiles")
        .owner("textures")
        .role(helio_tasks::Role::Io);
    helio_tasks::spawn_service(spec, move |ctx| {
        tracing::info!("reading texture tiles");
        while !ctx.stop_requested() {
            let Ok(request) = ctx.wait(|| requests.recv()) else {
                break;
            };
            request.run();
        }
    })
    .map(drop)
}
