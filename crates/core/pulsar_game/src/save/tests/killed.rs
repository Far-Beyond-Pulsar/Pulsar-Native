//! A server is killed at a random moment, again and again, while its players
//! trade: no trade is lost once it was called done, and none happened for one
//! side only. The bank writes every trade into a log, which is saved apart from
//! it and is never ahead of the coins nor behind them.
//!
//! The server is this test program, started a second time
//! ([`the_server_that_is_killed`]). It says what it does on its standard
//! output before it does it. The test replays that, kills the server, starts
//! it again, and compares.
//!
//! `PULSAR_KILLS` is how often (1000 for the whole check), and
//! `PULSAR_TEST_POSTGRES` the address of a database to do it with too.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use pulsar_events::builtin::GameSaved;

use super::keep::{come, serve_in};
use super::left::world_of;
use super::players::{project, put_under, roles_of, seat, set_coins};
use super::*;
use crate::logs::diary::{lines, write};

const PLAYERS: [(i64, &str); 4] = [(1, "ann"), (2, "bob"), (3, "eve"), (4, "joe")];
/// The one that is no player: the level's own.
const BANK: usize = PLAYERS.len();
const WHERE: &str = "PULSAR_KILLED_WORLD";
const PROJECT: &str = "PULSAR_KILLED_PROJECT";
const SEED: &str = "PULSAR_KILLED_SEED";
/// So many lines the bank writes of each trade: some twenty fill a block.
const LINES: usize = 300;
/// What the server says begins with this.
const SAYS: &str = "server: ";

/// How much everyone has, who has the one crate, and the last trade.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Books {
    coins: [i32; BANK + 1],
    crate_at: usize,
    trades: u64,
}

impl Books {
    fn new() -> Self {
        let mut coins = [10; BANK + 1];
        coins[BANK] = 1;
        Self {
            coins,
            crate_at: BANK,
            trades: 0,
        }
    }

    /// `coins` go from one to the other, and the crate when they have it.
    fn trade(&mut self, from: usize, to: usize, coins: i32) {
        self.coins[from] -= coins;
        self.coins[to] += coins;
        if self.crate_at == from {
            self.crate_at = to;
        }
        self.trades += 1;
    }
}

pub(super) struct Random(pub(super) u64);

impl Random {
    /// Numbers from the seed that the variable `name` holds, or from `usual`.
    /// The seed is printed, and a test that fails shows its output: set the
    /// variable to it to make the same choices again.
    pub(super) fn seeded(name: &str, usual: u64) -> Self {
        let seed = std::env::var(name)
            .ok()
            .and_then(|seed| seed.parse().ok())
            .unwrap_or(usual);
        println!("rerun with {name}={seed}");
        Self(seed)
    }
}

impl Random {
    pub(super) fn below(&mut self, limit: u64) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) % limit
    }
}

/// The object with the vault of `who`.
fn holder(game: &TickLoop, who: usize) -> String {
    match PLAYERS.get(who) {
        Some((player, _)) => roles_of(game, *player)[0].clone(),
        None => "bank".to_owned(),
    }
}

fn coins_of(game: &TickLoop, id: &str) -> VaultComponent {
    vaults(&game.scene_store.read().world, id)[0].1.clone()
}

/// The world of the server as the test counts it. The last trade is written on
/// every vault that took part in one.
fn count(game: &TickLoop) -> Books {
    let world = world_of(game);
    let mut books = Books::new();
    let at = world["crate"]["parent"].as_str().map(str::to_owned);
    books.crate_at = usize::MAX;
    for who in 0..=BANK {
        let id = holder(game, who);
        let vault = coins_of(game, &id);
        books.coins[who] = vault.coins;
        books.trades = books.trades.max(vault.label.parse().unwrap_or(0));
        if at.as_deref() == Some(id.as_str()) {
            books.crate_at = who;
        }
    }
    books
}

fn trade(game: &TickLoop, books: &mut Books, from: usize, to: usize, coins: i32) {
    books.trade(from, to, coins);
    for who in [from, to] {
        let id = holder(game, who);
        set_coins(game, &id, books.coins[who]);
        let mut store = game.scene_store.write();
        let instance = vaults(&store.world, &id)[0].0;
        let mut vault = store.world.get_mut::<VaultComponent>(instance).unwrap();
        vault.label = books.trades.to_string();
    }
    if books.crate_at == to {
        put_under(game, "crate", Some(&holder(game, to)));
    }
}

/// Not a test: the server the test below kills.
#[test]
#[ignore = "started by the test that kills it"]
fn the_server_that_is_killed() {
    let (Ok(place), Ok(root), Ok(seed)) = (
        std::env::var(WHERE),
        std::env::var(PROJECT),
        std::env::var(SEED),
    ) else {
        return;
    };
    let mut random = Random(seed.parse().unwrap());
    let store = pulsar_world_store::open(&place).unwrap();
    // One cut after the other.
    let mut game = serve_in(root.as_ref(), store, Duration::ZERO);
    let _saved = game.events.bus().subscribe(|e: &GameSaved| {
        assert_eq!(e.error, "");
        println!("{SAYS}kept {}", e.slot);
    });
    come(&mut game, &PLAYERS);
    let mut books = count(&game);
    let logged = lines(&game, "bank");
    let expected = (1..=books.trades as u32).flat_map(|trade| [trade; LINES]);
    assert!(logged.iter().copied().eq(expected), "another log");
    // Every server is another author.
    let author = 1000 + seed.parse::<u32>().unwrap();
    let Books {
        coins, crate_at, ..
    } = &books;
    println!("{SAYS}found {} {crate_at} {coins:?}", books.trades);
    let mut here: BTreeSet<usize> = (0..=BANK).collect();
    loop {
        for _ in 0..random.below(3) {
            let of: Vec<usize> = here.iter().copied().collect();
            let from = of[random.below(of.len() as u64) as usize];
            let to = of[random.below(of.len() as u64) as usize];
            if from == to {
                continue;
            }
            let coins = random.below(20) as i32;
            println!("{SAYS}trade {} {from} {to} {coins}", books.trades + 1);
            trade(&game, &mut books, from, to, coins);
            write(&game, "bank", author, [books.trades as u32; LINES]);
            game.save_game(books.trades.to_string());
        }
        // Someone leaves with what they just got, or those who left are back.
        match random.below(12) {
            0 if here.len() > 2 => {
                here.remove(&(random.below(PLAYERS.len() as u64) as usize));
                let still: Vec<_> = here.iter().filter_map(|who| PLAYERS.get(*who)).collect();
                let still: Vec<_> = still.into_iter().copied().collect();
                seat(&mut game, &still);
            }
            1 => {
                come(&mut game, &PLAYERS);
                here = (0..=BANK).collect();
            }
            _ => {
                game.tick_once();
            }
        }
    }
}

/// What a server said until it was killed.
#[derive(Default)]
struct Said {
    found: Option<Books>,
    trades: BTreeMap<u64, (usize, usize, i32)>,
    kept: u64,
}

fn listen(lines: impl Iterator<Item = String>) -> Said {
    let mut said = Said::default();
    for line in lines {
        // The test runner may have begun the line.
        let Some((_, line)) = line.split_once(SAYS) else {
            continue;
        };
        let (what, rest) = line.split_once(' ').unwrap();
        let numbers = rest.split(|c: char| !c.is_ascii_digit() && c != '-');
        let numbers: Vec<i64> = numbers.filter_map(|n| n.parse().ok()).collect();
        match what {
            "found" => {
                let mut books = Books::new();
                books.trades = numbers[0] as u64;
                books.crate_at = numbers[1] as usize;
                for (coins, number) in books.coins.iter_mut().zip(&numbers[2..]) {
                    *coins = *number as i32;
                }
                said.found = Some(books);
            }
            "trade" => {
                let trade = (numbers[1] as usize, numbers[2] as usize, numbers[3] as i32);
                said.trades.insert(numbers[0] as u64, trade);
            }
            _ => said.kept = said.kept.max(numbers[0] as u64),
        }
    }
    said
}

/// Start the server, and kill it `after` it has found its world, or before.
fn run_and_kill(root: &Path, place: &str, seed: u64, after: Duration, early: bool) -> Said {
    let mut server = Command::new(std::env::current_exe().unwrap())
        .args(["save::tests::killed::the_server_that_is_killed", "--exact"])
        .args(["--ignored", "--nocapture"])
        .env(PROJECT, root)
        .env(WHERE, place)
        .env(SEED, seed.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let output = BufReader::new(server.stdout.take().unwrap());
    let (found, hears) = std::sync::mpsc::channel();
    let listener = std::thread::spawn(move || {
        listen(output.lines().map_while(Result::ok).inspect(|line| {
            if line.contains("found") {
                let _ = found.send(());
            }
        }))
    });
    if !early {
        // An error also ends the wait: the pipe closes.
        let _ = hears.recv_timeout(Duration::from_secs(120));
    }
    std::thread::sleep(after);
    let ended = server.try_wait().unwrap();
    server.kill().unwrap();
    server.wait().unwrap();
    let said = listener.join().unwrap();
    if let Some(status) = ended {
        let mut why = String::new();
        let mut errors = server.stderr.take().unwrap();
        std::io::Read::read_to_string(&mut errors, &mut why).unwrap();
        panic!("the server ended by itself ({status}): {why}");
    }
    said
}

fn kill_again_and_again(root: &Path, place: &str, kills: u64) {
    let mut random = Random::seeded("PULSAR_KILL_SEED", 0x9E37_79B9_7F4A_7C15);
    // Every trade that may have happened, and how many were called done.
    let mut trades: BTreeMap<u64, (usize, usize, i32)> = BTreeMap::new();
    let (mut kept, mut confirmed, mut lost) = (0, 0, 0);
    let started = Instant::now();
    for kill in 0..=kills {
        let early = kill % 10 == 9;
        let after = Duration::from_micros(random.below(if early { 1_500_000 } else { 150_000 }));
        let said = run_and_kill(root, place, kill + 1, after, early);
        let Some(found) = said.found else {
            assert!(early, "the server did not start");
            continue;
        };
        let mut expected = Books::new();
        for (_, (from, to, coins)) in trades.range(..=found.trades) {
            expected.trade(*from, *to, *coins);
        }
        assert_eq!(found, expected, "after kill {kill}: a trade in part");
        assert!(
            found.trades >= kept,
            "after kill {kill}: trade {kept} was done, and the last one is {}",
            found.trades
        );
        lost += trades.range(found.trades + 1..).count();
        trades.retain(|trade, _| *trade <= found.trades);
        trades.extend(said.trades);
        confirmed += said.kept.saturating_sub(kept);
        kept = kept.max(said.kept);
    }
    println!(
        "{kills} kills in {:?}: {} trades, {confirmed} called done and all there; \
         {lost} others gone for both sides",
        started.elapsed(),
        trades.len(),
    );
    assert!(confirmed > kills, "it hardly traded");
}

#[test]
fn killed_at_any_moment_no_trade_is_lost_or_doubled() {
    let kills = std::env::var("PULSAR_KILLS").ok();
    let kills = kills.and_then(|kills| kills.parse().ok()).unwrap_or(10);
    let dir = project();
    let level = dir.path().join("test.level");
    let text = std::fs::read_to_string(&level).unwrap();
    let mut file: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut bank = file["objects"][0].clone();
    bank["id"] = json!("bank");
    let objects = file["objects"].as_array_mut().unwrap();
    objects.insert(0, bank);
    let crate_ = objects.iter_mut().find(|object| object["id"] == "crate");
    crate_.unwrap()["parent"] = json!("bank");
    file["components"]["bank"] = json!([vault(1, None)]);
    std::fs::write(&level, file.to_string()).unwrap();
    let place = dir.path().join("world.db").display().to_string();
    let mut places = vec![place];
    if let Ok(database) = std::env::var("PULSAR_TEST_POSTGRES") {
        if cfg!(feature = "postgres") {
            places.push(format!("{database}#killed-{}", std::process::id()));
        }
    }
    for place in places {
        println!("{place}");
        kill_again_and_again(dir.path(), &place, kills);
    }
}
