//! A dedicated server: the game's loop with nobody playing at it, no window
//! and no renderer. What the `main` of `<name>-server` calls, the program
//! `pulsar package --server` builds (`pulsar_platforms::entry::prepare_server`).
//!
//! ```rust,ignore
//! fn main() {
//!     std::process::exit(pulsar_game::server::run(game::setup));
//! }
//! ```
//!
//! [`run`] reads the command line ([`ServerOptions`]), finds the content as a
//! game does ([`crate::standalone::install_content`]), listens, loads the
//! level and ticks at a fixed rate until it is told to stop (`stop`: Ctrl+C, a
//! terminate signal, or a line with `--stdin`; a script that quits; `--ticks`).
//! It then says goodbye to its players and ends the session.
//!
//! With `--world` the world outlives the server: it is written to a file or a
//! database as it is played, and the next server goes on with it
//! ([`TickLoop::keep_world`]).
//!
//! With `--zones` it is one of several that have one world together
//! ([`crate::zones`]): the server of a zone ([`host`]: of whichever needs one),
//! a gateway that players join ([`crate::net::Gateway`]), or the director
//! ([`direct`]).
//!
//! What it prints goes to standard output; `--log FILE` also writes it to a
//! file that never takes more disk than the project's limit.

mod direct;
mod host;
mod log;
mod options;
mod pace;
mod part;
mod stop;

pub use options::{ServerOptions, USAGE};

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_settings::project::multiplayer as keys;
use pulsar_world_registry::SessionKind;

use crate::game_control::LevelEvent;
use crate::net::door::Command;
use crate::net::setting;
use crate::standalone::{self, HeadlessReport, LaunchOptions, HEADLESS_REPORT_PREFIX};
use crate::tick::TickLoop;
use pace::Pace;
use part::Part;
use stop::{stop_signal, stop_signal_and_lines};

/// How often the server says how it is doing.
const STATUS_EVERY: Duration = Duration::from_secs(60);

/// Run the server with this process's command line. Returns the exit code: 0
/// when it was stopped, 1 when it could not start or, with `--ticks`, scripts
/// failed, 2 for bad arguments.
pub fn run(setup: impl Fn(&mut TickLoop) -> Result<(), String>) -> i32 {
    let options = match ServerOptions::from_env() {
        Ok(options) => options,
        Err(message) => {
            // CLI output: bad arguments are reported to the person at the terminal.
            // style: allow println - the server's output is its interface
            eprintln!("{message}");
            return 2;
        }
    };
    let counted = options.ticks.is_some();
    let printing = pulsar_std::console::start();
    let served = serve(options, setup, |_| {});
    // What the game printed comes before what is said about its run.
    drop(printing);
    match served {
        Ok(report) if counted => {
            // The report on stdout is the process interface (a parent parses it).
            // style: allow println - the server's output is its interface
            println!("{HEADLESS_REPORT_PREFIX}{}", report.to_json());
            i32::from(!report.ok())
        }
        Ok(_) => 0,
        Err(message) => {
            // The log may not have been open yet.
            // style: allow println - the server's output is its interface
            eprintln!("{message}");
            1
        }
    }
}

/// [`run`] with explicit options, calling `play` before each tick: what the
/// program itself does in the game, besides its scripts. Returns once the
/// server stopped.
pub fn serve(
    options: ServerOptions,
    setup: impl Fn(&mut TickLoop) -> Result<(), String>,
    play: impl Fn(&mut TickLoop),
) -> Result<HeadlessReport, String> {
    let part = Part::of(&options)?;
    let content = standalone::install_content(&LaunchOptions {
        content: options.content.clone(),
        ..LaunchOptions::default()
    })?;
    // First: the log's limit and the tick rate are the project's settings.
    standalone::prepare_engine(&content)?;
    let _log = log::open(options.log.as_deref(), setting(keys::LOG_LIMIT_MB) << 20)?;
    let served = serve_part(&options, &part, &content, &setup, &play);
    if let Err(message) = &served {
        // Here, because the log ends with this function.
        tracing::error!("{message}");
    }
    served
}

fn serve_part(
    options: &ServerOptions,
    part: &Part,
    content: &ContentRoot,
    setup: &Setup<'_>,
    play: &dyn Fn(&mut TickLoop),
) -> Result<HeadlessReport, String> {
    let step = options.step();
    match part {
        Part::Gateway { ground, number } => {
            part::run_gateway(options, ground, *number)?;
            return Ok(HeadlessReport::default());
        }
        Part::Director { file } => {
            direct::run_director(options, file)?;
            return Ok(HeadlessReport::default());
        }
        Part::Host { file, address } => {
            host::run_host(options, (file, address), content, (setup, play))?;
            return Ok(HeadlessReport::default());
        }
        Part::Whole | Part::Zone { .. } => {}
    }

    let mut game = begin_game(options, step, setup)?;
    if let Some(file) = &options.refused_players {
        game.set_refused_players(file);
    }
    // Before anyone can join: another server may have the world.
    let known = match options.world() {
        Some(world) => {
            let every = Duration::from_secs(setting(keys::KEEP_WORLD_S));
            game.keep_world(&world, every)
                .map_err(|error| format!("--world: {error}"))?
        }
        None => false,
    };
    if let Part::Zone { map, me } = part {
        let (secret, listen) = (options.zone_secret()?, options.zone_listen.as_deref());
        game.serve_zone(Arc::clone(map), *me, &secret, listen)
            .map_err(|error| format!("--zone {}: {error}", map.name(*me)))?;
        tracing::info!(zone = map.name(*me), "Dedicated server");
    } else {
        serve_players(&mut game, options)?;
    }
    let (stop, lines) = stop_signal_and_lines(options.stdin);
    let turn = Turn {
        goes_on: &mut |game, _| {
            for line in lines.try_iter() {
                let said = Command::read(&line).and_then(|command| game.obey_host(command));
                answer(&line, said);
            }
            !stop.load(Ordering::Relaxed)
        },
        play,
    };
    run_level(&mut game, content, options, (step, known), turn)
}

/// What a program adds to each game it makes.
type Setup<'a> = dyn Fn(&mut TickLoop) -> Result<(), String> + 'a;

/// What is done before each tick.
struct Turn<'a> {
    /// `false`: there is no other tick.
    goes_on: &'a mut dyn FnMut(&mut TickLoop, &mut Pace) -> bool,
    /// What the program does in the game: a part of the tick, for the clock.
    play: &'a dyn Fn(&mut TickLoop),
}

fn begin_game(
    options: &ServerOptions,
    step: Duration,
    setup: &Setup<'_>,
) -> Result<TickLoop, String> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let mut game = TickLoop::new(TickMode::Fixed { dt: step }, threads);
    setup(&mut game).map_err(|e| format!("Level setup failed: {e}"))?;
    game.set_session_kind(SessionKind::Headless);
    // The network has a thread of its own, which keeps the players while a
    // level loads.
    game.set_blocking_level_loads(true);
    // For the report of a counted run; a server that stays up would only pile
    // them up.
    game.collect_script_problems(options.ticks.is_some());
    Ok(game)
}

/// Take players: the world is this server's alone.
fn serve_players(game: &mut TickLoop, options: &ServerOptions) -> Result<(), String> {
    if game.has_kept_zone() {
        return Err("--world: it is a zone's of a world on several servers; \
                    give --zones and --zone too"
            .to_owned());
    }
    let port = options.port.unwrap_or_else(|| setting(keys::PORT) as u16);
    let password = options.password()?;
    if let Some(service) = options.session_service.clone() {
        game.set_session_service(service);
    }
    let address = game.serve(
        ([0, 0, 0, 0], port).into(),
        password.as_deref(),
        options.max_players,
    )?;
    tracing::info!(
        %address,
        password = password.is_some(),
        "Dedicated server"
    );
    if let Some(certificate) = options.certificate()? {
        let admitted = game.admit_browsers(certificate);
        admitted.map_err(|error| format!("browsers cannot join: {error}"))?;
    }
    Ok(())
}

/// Tell whoever wrote `line` what came of it: in the log, which is all a server
/// says.
fn answer(line: &str, said: Result<String, String>) {
    match said {
        Ok(said) => tracing::info!("{said}"),
        Err(error) => tracing::warn!("`{line}`: {error}"),
    }
}

/// Load the first level, or with `known` the world that was kept, and tick
/// while the `turn` goes on.
fn run_level(
    game: &mut TickLoop,
    content: &ContentRoot,
    options: &ServerOptions,
    (step, known): (Duration, bool),
    turn: Turn<'_>,
) -> Result<HeadlessReport, String> {
    let level = match &options.level {
        _ if known => {
            standalone::start_game_instance(game, content);
            game.request_kept_world();
            game.requested_level()
        }
        Some(level) => {
            if !content.exists(level) {
                return Err(format!("--level: the content has no `{level}`"));
            }
            standalone::start_game_instance(game, content);
            game.request_level(level.clone());
            Some(level.clone())
        }
        None => standalone::start_game(game, content),
    };
    game.process_level_requests()?;

    let control = game.control();
    let mut levels_loaded = Vec::new();
    let mut pace = Pace::new(step, Instant::now());
    if options.zone.is_some() || options.host.is_some() {
        pace = pace.in_step();
    }
    let mut status = Instant::now() + STATUS_EVERY;
    let mut ran = 0;
    let watch = crate::tick::watch_tick_loop();
    while options.ticks.is_none_or(|ticks| ran < ticks) {
        watch.context().heartbeat();
        if control.quit_requested() || !(turn.goes_on)(game, &mut pace) {
            break;
        }
        let zone_error = || game.zone_error().map(ToString::to_string);
        if let Some(error) = game.world_lost().map(str::to_owned).or_else(zone_error) {
            // What it goes on with would not be kept.
            game.end_session();
            return Err(error);
        }
        let started = Instant::now();
        (turn.play)(game);
        game.tick_once();
        standalone::step_scene(game);
        ran += 1;
        for event in control.take_level_events() {
            if let LevelEvent::Loaded { level, .. } = event {
                levels_loaded.push(level);
            }
        }
        let now = Instant::now();
        if now >= status {
            report_status(game, &mut pace);
            status = now + STATUS_EVERY;
        }
        if let Some(wait) = pace.ticked(started, now) {
            std::thread::sleep(wait);
        }
    }
    // A long goodbye is not a stalled tick.
    drop(watch);
    tracing::info!(ticks = ran, "The server stops");
    Ok(standalone::finish_run(
        game,
        content,
        level,
        levels_loaded,
        ran,
    ))
}

fn report_status(game: &TickLoop, pace: &mut Pace) {
    let net = game.net_status();
    let load = pace.take_load();
    let loads = game.server_player_loads();
    let turned_away = game.server_stats().unwrap_or_default().turned_away;
    tracing::info!(
        players = net.peers,
        objects = net.objects,
        ticks = load.ticks,
        tick_average_ms = load.average().as_secs_f64() * 1e3,
        tick_worst_ms = load.worst.as_secs_f64() * 1e3,
        ticks_lost = load.lost,
        queued_bytes = loads.iter().map(|load| load.queued_bytes).sum::<usize>(),
        turned_away,
        "Status"
    );
}
