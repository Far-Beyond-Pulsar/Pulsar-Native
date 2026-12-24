//! A browser and a desktop player on one server, compared with it.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use pulsar_game::tick::TickLoop;
use pulsar_net::link_sim::LinkQuality;

use crate::relay::Relay;
use crate::seen::{game, Seen, OBJECTS};
use crate::web::Site;
use crate::world::{Server, PASSWORD};
use crate::{Options, Result};

/// The default position step (2 mm), and rounding.
const STEP: f64 = 0.0021;
const MOVES: Duration = Duration::from_secs(8);
const PATIENCE: Duration = Duration::from_secs(40);
/// Objects that end meanwhile.
const ENDED: usize = 20;

/// Ends with the check, however that ends.
struct Browser(Child);

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Browser {
    fn open(options: &Options, profile: &Path, page: &str) -> Result<Self> {
        let given = options.browser.clone();
        let given = given.or_else(|| std::env::var_os("CHROME").map(PathBuf::from));
        let known = ["chromium", "google-chrome", "chrome", "firefox"].map(PathBuf::from);
        for program in given.map_or(known.to_vec(), |given| vec![given]) {
            let mut command = Command::new(&program);
            if program.to_string_lossy().contains("firefox") {
                command.args(["--headless", "--profile"]).arg(profile);
            } else {
                let profile = format!("--user-data-dir={}", profile.display());
                command
                    .args(["--headless=new", "--no-sandbox", "--disable-gpu"])
                    .args(["--no-first-run", "--enable-logging=stderr", &profile]);
            }
            let child = command
                .arg(page)
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn();
            if let Ok(child) = child {
                return Ok(Self(child));
            }
        }
        Err("there is no browser: give --browser".into())
    }
}

/// How far two players are from what is so: objects that are missing, there
/// though they ended, or elsewhere.
fn wrong(seen: &Seen, truth: &Seen) -> usize {
    let near = |a: &[f64; 3], b: &[f64; 3]| (0..3).all(|axis| (a[axis] - b[axis]).abs() <= STEP);
    let right = seen.objects.iter().filter(|(index, at)| {
        let is = truth.objects.iter().find(|(it, _)| it == index);
        is.is_some_and(|(_, is)| near(at, is))
    });
    let right = right.count();
    (seen.objects.len() - right) + (truth.objects.len() - right)
}

struct Case {
    server: Server,
    desktop: TickLoop,
    site: Site,
    relay: Relay,
}

impl Case {
    fn turn(&mut self) -> Result<()> {
        let until = Instant::now() + Duration::from_millis(16);
        self.server.game.tick_once();
        self.desktop.tick_once();
        self.site.turn();
        while Instant::now() < until {
            self.relay.turn()?;
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) -> Result<Duration> {
        let begun = Instant::now();
        while !done(self) {
            if begun.elapsed() > PATIENCE {
                let page = self.site.seen.as_ref();
                let there = page.map(|seen| (seen.joined, seen.objects.len()));
                return Err(
                    format!("{what}: not so after {PATIENCE:?}. The page: {there:?}").into(),
                );
            }
            self.turn()?;
        }
        println!("{what}: {:.1} s", begun.elapsed().as_secs_f64());
        Ok(begun.elapsed())
    }

    /// Whether both players see what is so.
    fn agree(&self) -> bool {
        let truth = Seen::by(&self.server.game);
        let page = self.site.seen.as_ref();
        page.is_some_and(|page| wrong(page, &truth) == 0)
            && wrong(&Seen::by(&self.desktop), &truth) == 0
    }
}

pub fn run(options: &Options, page: &Path) -> Result<()> {
    let server = Server::open(0)?;
    let quality = LinkQuality {
        loss: options.loss,
        latency: Duration::from_millis(if options.loss > 0.0 { 20 } else { 0 }),
        ..LinkQuality::default()
    };
    let mut desktop = game();
    desktop.connect_over(&server.address.to_string(), Some(PASSWORD), quality)?;
    let relay = Relay::open(server.address, quality)?;
    let site = Site::open(0, page, &format!("{}#{}", relay.address()?, server.hash))?;
    let mut case = Case {
        server,
        desktop,
        site,
        relay,
    };
    let profile = tempfile::tempdir()?;
    let address = format!("http://{}/", case.site.address()?);
    let browser = Browser::open(options, profile.path(), &address)?;

    case.until("Both have joined", |case| {
        case.server.game.net_status().peers == 2
    })?;
    case.until("Both see everything", |case| {
        let seen = |seen: &Seen| seen.objects.len() == OBJECTS;
        seen(&Seen::by(&case.desktop)) && case.site.seen.as_ref().is_some_and(seen)
    })?;

    let begun = Instant::now();
    let (mut slowest, mut ended) = (0.0_f64, false);
    while begun.elapsed() < MOVES {
        case.server.go_on();
        if !ended && begun.elapsed() > MOVES / 2 {
            case.server.end(ENDED);
            ended = true;
        }
        case.turn()?;
        slowest = slowest.max(case.site.seen.as_ref().map_or(0.0, |seen| seen.step_ms));
    }
    println!("The page's slowest step: {slowest:.1} ms");
    case.until("Everything stands still, and both see where", Case::agree)?;

    case.site.leave = true;
    case.until("The page left, and the server knows", |case| {
        case.server.game.net_status().peers == 1
    })?;
    drop(browser);
    println!("A browser and a desktop player saw the same");
    Ok(())
}
