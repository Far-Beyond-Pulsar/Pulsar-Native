//! A server that takes a zone when the director says so (`--host`,
//! `crate::zones::director`), and another one after it: it waits, is the
//! server of the zone until it is to give it back, and waits again.
//!
//! The zone is in a store of its own, wherever its server runs. While the one
//! before still has it open, this one waits: it writes its last seconds.
//!
//! One that is told to stop ([`stop_signal`]) tells the director
//! first, so that another takes its zone at once.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pulsar_content::ContentRoot;
use pulsar_settings::project::multiplayer as keys;
use pulsar_world_store::{Store, StoreError};

use super::pace::Pace;
use super::{begin_game, run_level, stop_signal, ServerOptions, Setup, Turn};
use crate::net::setting;
use crate::tick::TickLoop;
use crate::zones::desk::{Desk, Told};

use crate::zones::directory::{name_of, Directory};
use crate::zones::links::End;
use crate::zones::says::{DirectorSays, ServerSays};
use crate::zones::world::WorldFile;
use crate::zones::Zone;

/// How often it says how it does.
pub(super) const REPORT_EVERY: Duration = Duration::from_secs(1);
/// How long it waits, told to stop, until the director lets it go. The
/// director gives up earlier (`director::LEAVING`).
const LEAVE: Duration = Duration::from_secs(15);
/// How often it looks for a store that another server has.
const AGAIN: Duration = Duration::from_millis(50);

/// What stands for the zone's name in `--world`.
pub(super) const ZONE_IN_WORLD: &str = "{zone}";

/// Be a server of the world of `file`, which others find at `address`, until
/// told to stop.
pub(super) fn run_host(
    options: &ServerOptions,
    (file, address): (&WorldFile, &str),
    content: &ContentRoot,
    (setup, play): (&Setup<'_>, &dyn Fn(&mut TickLoop)),
) -> Result<(), String> {
    let secret = options.zone_secret()?;
    let number = uuid::Uuid::new_v4().as_fields().0;
    let desk = Desk::open(
        End::Host(number),
        &file.director,
        &secret,
        Some(address.to_owned()),
    );
    let mut host = Host {
        desk: desk.map_err(|error| format!("--host: {error}"))?,
        stop: stop_signal(options.stdin),
        directory: None,
        leaves: None,
        checks: false,
        reported: Instant::now(),
        busy: Duration::ZERO,
    };
    tracing::info!(address, director = %file.director, "Waits for a zone");
    let mut game = (options, address, secret.as_str(), content, setup, play);
    while let Some(zone) = host.next_zone() {
        let served = host.serve(zone, &mut game);
        let why = served.err().unwrap_or_default();
        if !why.is_empty() {
            tracing::error!(zone = zone.0, "The zone is given back: {why}");
        }
        host.desk.say(ServerSays::Rests { why });
        if host.is_over() {
            break;
        }
    }
    tracing::info!("The server stops");
    Ok(())
}

/// What a game is made of, for each zone anew.
type Makings<'a> = (
    &'a ServerOptions,
    &'a str,
    &'a str,
    &'a ContentRoot,
    &'a Setup<'a>,
    &'a dyn Fn(&mut TickLoop),
);

struct Host {
    desk: Desk,
    stop: Arc<AtomicBool>,
    directory: Option<Directory>,
    /// It said so then.
    leaves: Option<Instant>,
    /// It is to give the zone back once it is known to have nothing.
    checks: bool,
    reported: Instant,
    /// What the network thread had done then.
    busy: Duration,
}

impl Host {
    /// Whether to stop now: it was told to, and nobody waits for it.
    fn is_over(&mut self) -> bool {
        if !self.stop.load(Ordering::Relaxed) {
            return false;
        }
        let since = *self.leaves.get_or_insert_with(|| {
            self.desk.say(ServerSays::Leaves);
            Instant::now()
        });
        !self.desk.is_there() || since.elapsed() > LEAVE
    }

    /// Wait for a zone. `None`: it is to stop.
    fn next_zone(&mut self) -> Option<Zone> {
        while !self.is_over() {
            match self.desk.wait(AGAIN) {
                Some(Told::Directory(directory)) => self.directory = Some(directory),
                Some(Told::Do(DirectorSays::Take(zone))) => return Some(Zone(zone)),
                Some(Told::Do(DirectorSays::GiveBack { .. })) => {
                    let why = String::new();
                    self.desk.say(ServerSays::Rests { why });
                }
                Some(Told::Do(DirectorSays::Stop)) => break,
                Some(Told::Do(DirectorSays::Directory(_))) | None => {}
            }
        }
        // Whatever is asked of it now comes too late.
        self.stop.store(true, Ordering::Relaxed);
        None
    }

    /// Open the store of `zone` once nobody else has it. `None`: it is to give
    /// the zone back.
    fn open(&mut self, place: &str) -> Result<Option<Box<dyn Store>>, String> {
        loop {
            match pulsar_world_store::open(place) {
                Ok(store) => return Ok(Some(store)),
                Err(StoreError::Taken(_)) => {}
                Err(error) => return Err(format!("--world: {error}")),
            }
            match self.desk.wait(AGAIN) {
                Some(Told::Directory(directory)) => self.directory = Some(directory),
                Some(Told::Do(DirectorSays::GiveBack { .. })) => return Ok(None),
                Some(Told::Do(DirectorSays::Stop)) => {
                    self.stop.store(true, Ordering::Relaxed);
                    return Ok(None);
                }
                Some(Told::Do(_)) | None => {}
            }
            if self.is_over() {
                return Ok(None);
            }
        }
    }

    /// Be the server of `zone` until it is to be given back.
    fn serve(
        &mut self,
        zone: Zone,
        (options, address, secret, content, setup, play): &mut Makings<'_>,
    ) -> Result<(), String> {
        let place = options.world().unwrap_or_default();
        let place = place.replace(ZONE_IN_WORLD, &name_of(zone));
        let Some(store) = self.open(&place)? else {
            return Ok(());
        };
        let step = options.step();
        let mut game = begin_game(options, step, setup)?;
        let every = Duration::from_secs(setting(keys::KEEP_WORLD_S));
        let known = game
            .keep_world_in(store, every)
            .map_err(|error| format!("--world: {error}"))?;
        let directory = self.directory.as_ref().ok_or("nobody said what is where")?;
        let map = Arc::new(directory.map().map_err(|error| error.to_string())?);
        let listen = options.zone_listen.as_deref().unwrap_or(address);
        game.serve_zone(map, zone, secret, Some(listen))
            .map_err(|error| error.to_string())?;
        self.desk.say(ServerSays::Has(zone.0));
        self.checks = false;
        self.reported = Instant::now();
        self.busy = Duration::ZERO;
        let mut watch = |game: &mut TickLoop, pace: &mut Pace| self.goes_on(game, pace);
        let turn = Turn {
            goes_on: &mut watch,
            play: *play,
        };
        run_level(&mut game, content, options, (step, known), turn)?;
        Ok(())
    }

    /// Between two ticks. `false`: the zone is to be given back.
    fn goes_on(&mut self, game: &mut TickLoop, pace: &mut Pace) -> bool {
        while let Some(told) = self.desk.hear() {
            match told {
                Told::Directory(directory) => {
                    match directory.map() {
                        Ok(map) => game.set_zone_map(&Arc::new(map)),
                        Err(error) => tracing::error!("Unusable borders: {error}"),
                    }
                    self.directory = Some(directory);
                }
                Told::Do(DirectorSays::GiveBack { empty: false }) => return false,
                Told::Do(DirectorSays::GiveBack { empty: true }) => {
                    // Something may have come since it said that it has nothing.
                    game.look_whether_zone_is_empty();
                    self.checks = true;
                }
                Told::Do(DirectorSays::Stop) => {
                    self.stop.store(true, Ordering::Relaxed);
                    self.leaves.get_or_insert_with(Instant::now);
                    return false;
                }
                Told::Do(DirectorSays::Take(_) | DirectorSays::Directory(_)) => {}
            }
        }
        if self.checks {
            match game.zone_is_empty() {
                Some(true) => return false,
                Some(false) => {
                    self.checks = false;
                    self.desk.say(ServerSays::Stays);
                }
                None => {}
            }
        }
        if self.reported.elapsed() >= REPORT_EVERY {
            let since = std::mem::replace(&mut self.reported, Instant::now()).elapsed();
            let busy = game.server_stats().unwrap_or_default().busy;
            let network = busy.saturating_sub(std::mem::replace(&mut self.busy, busy));
            // Each is a thread: the one with more to do is what cannot keep up.
            let load = pace.take_share().max(network.div_duration_f32(since));
            if let Some(report) = game.zone_report(load) {
                self.desk.say(ServerSays::Report(report));
            }
        }
        !self.is_over()
    }
}
