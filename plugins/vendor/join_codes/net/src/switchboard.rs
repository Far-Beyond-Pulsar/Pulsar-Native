//! The relay server's part: who hosts under which code, who plays with whom,
//! and the datagrams between them.
//!
//! An end is kept only once it has shown, with a cookie, that it is where it
//! says ([`Cookies`]), and is forgotten when it has said nothing for
//! [`QUIET_US`]. The answer to a stranger is shorter than what they sent, so a
//! relay is of no use to flood somebody else.

use std::collections::HashMap;
use std::net::SocketAddr;

use super::{Code, Message, Refusal, Secret, random};
use pulsar_net::guard::drain;
use pulsar_net::guard::{Admission, Allowance, Cookies, customer};
use pulsar_net::secure::SecureError;
use pulsar_net::udp::{Datagrams, HEADERS, MAX_DATAGRAM};

/// An end that has said nothing for this long is gone.
const QUIET_US: u64 = 30_000_000;
const SWEEP_US: u64 = 1_000_000;
/// How long a game's bytes may be saved up.
const BURST_S: f64 = 0.25;

/// What a [`Switchboard`] takes at most.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Games at once.
    pub games: usize,
    /// Players at once, of all games.
    pub players: usize,
    /// Players of one game at once.
    pub players_per_game: usize,
    /// Bytes a second passed on for one game, both ways, IP and UDP headers
    /// included. More is lost, as on any link that is full.
    pub bytes_per_s: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            games: 10_000,
            players: 100_000,
            players_per_game: 4096,
            bytes_per_s: 10 << 20,
        }
    }
}

/// What a [`Switchboard`] is doing, and did since it was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Load {
    /// Games that have a code.
    pub games: usize,
    /// Players who joined by one, through the relay or no longer.
    pub players: usize,
    /// Joins with a code that no game has.
    pub wrong_codes: u64,
    /// Datagrams passed on.
    pub passed: u64,
    /// Their bytes.
    pub passed_bytes: u64,
    /// Datagrams lost because their game had sent too much.
    pub over_limit: u64,
}

struct Game {
    key: Secret,
    host: SocketAddr,
    near: Option<SocketAddr>,
    heard_us: u64,
    players: usize,
    may_pass: Allowance,
}

struct Player {
    number: u32,
    code: Code,
    token: Secret,
    heard_us: u64,
}

/// A relay's state, polled by its owner; time is the owner's, in microseconds.
pub struct Switchboard {
    limits: Limits,
    cookies: Cookies,
    /// Kept apart, so that nobody who guesses codes keeps hosts out.
    may_open: Admission,
    may_join: Admission,
    games: HashMap<Code, Game>,
    /// The game at each host's address.
    hosts: HashMap<SocketAddr, Code>,
    players: HashMap<SocketAddr, Player>,
    /// Where the player with each number is.
    numbers: HashMap<u32, SocketAddr>,
    next_number: u32,
    swept_us: u64,
    load: Load,
}

impl Switchboard {
    /// A relay with no games yet.
    pub fn new(limits: Limits) -> Result<Self, SecureError> {
        Ok(Self {
            limits,
            cookies: Cookies::new()?,
            may_open: Admission::default(),
            may_join: Admission::default(),
            games: HashMap::new(),
            hosts: HashMap::new(),
            players: HashMap::new(),
            numbers: HashMap::new(),
            // A relay that starts anew does not take an old number for a new
            // player's.
            next_number: u32::from_be_bytes(random()?),
            swept_us: 0,
            load: Load::default(),
        })
    }

    /// What it is doing.
    pub fn load(&self) -> Load {
        Load {
            games: self.games.len(),
            players: self.players.len(),
            ..self.load
        }
    }

    /// Read what arrived at `io` and pass it on.
    pub fn poll(&mut self, io: &mut dyn Datagrams, now_us: u64) {
        if now_us >= self.swept_us + SWEEP_US {
            self.swept_us = now_us;
            self.sweep(now_us);
        }
        drain(io, |io, datagram, from| {
            self.hear(io, datagram, from, now_us);
        });
    }

    fn hear(&mut self, io: &mut dyn Datagrams, datagram: &[u8], from: SocketAddr, now_us: u64) {
        let answer = match Message::read(datagram) {
            Some(Message::Open { key, near, cookie }) => {
                let known = self.hosts.get(&from).and_then(|code| self.games.get(code));
                let known = known.is_some_and(|game| game.key == key);
                if !known && !self.shows(io, cookie, from, now_us) {
                    return;
                }
                if !known && !self.may_open.admits(from, now_us) {
                    return;
                }
                self.open(key, from, near, now_us)
            }
            Some(Message::Join {
                code,
                token,
                near,
                cookie,
            }) => {
                let known = self.players.get(&from);
                let known = known.is_some_and(|p| p.code == code && p.token == token);
                if !known && !self.shows(io, cookie, from, now_us) {
                    return;
                }
                if !known && !self.may_join.admits(from, now_us) {
                    return;
                }
                self.join(io, (code, token), (from, near), now_us)
            }
            Some(Message::Pass(datagram)) if datagram.len() <= MAX_DATAGRAM => {
                self.to_host(io, datagram, from, now_us)
            }
            Some(Message::PassOf(number, datagram)) if datagram.len() <= MAX_DATAGRAM => {
                self.to_player(io, number, datagram, from, now_us)
            }
            Some(Message::Close(key)) => {
                let code = Code::of(&key);
                if self.games.get(&code).is_some_and(|game| game.key == key) {
                    self.end(code);
                }
                None
            }
            _ => None,
        };
        if let Some(answer) = answer {
            let _ = io.send_to(&answer.write(), from);
        }
    }

    /// Whether `cookie` shows that somebody is there; if not they get one.
    fn shows(&self, io: &mut dyn Datagrams, cookie: &[u8], from: SocketAddr, now_us: u64) -> bool {
        let shows = self.cookies.holds(cookie, &[], from, now_us);
        if !shows {
            let cookie = self.cookies.make(&[], from, now_us);
            let _ = io.send_to(&Message::Cookie(&cookie).write(), from);
        }
        shows
    }

    fn open(
        &mut self,
        key: Secret,
        from: SocketAddr,
        near: Option<SocketAddr>,
        now_us: u64,
    ) -> Option<Message<'static>> {
        let code = Code::of(&key);
        if let Some(game) = self.games.get_mut(&code) {
            if game.key != key {
                return Some(Message::Refused(Refusal::Taken));
            }
            // Its router may have given it another port.
            self.hosts.remove(&game.host);
            (game.host, game.near, game.heard_us) = (from, near, now_us);
        } else {
            if self.games.len() >= self.limits.games {
                return Some(Message::Refused(Refusal::Full));
            }
            let game = Game {
                key,
                host: from,
                near,
                heard_us: now_us,
                players: 0,
                may_pass: Allowance::new(self.limits.bytes_per_s as f64 * BURST_S, now_us),
            };
            self.games.insert(code, game);
        }
        // A host that starts a new game at the same address has left the old.
        if let Some(old) = self.hosts.insert(from, code).filter(|old| *old != code) {
            self.end(old);
        }
        Some(Message::Opened(code))
    }

    fn join(
        &mut self,
        io: &mut dyn Datagrams,
        (code, token): (Code, Secret),
        (from, near): (SocketAddr, Option<SocketAddr>),
        now_us: u64,
    ) -> Option<Message<'static>> {
        let known = self.players.get_mut(&from);
        let known = known.filter(|p| p.code == code && p.token == token);
        let number = match known {
            Some(player) => {
                player.heard_us = now_us;
                player.number
            }
            None => {
                self.forget(from);
                let Some(game) = self.games.get(&code) else {
                    self.load.wrong_codes += 1;
                    return Some(Message::Refused(Refusal::NoGame));
                };
                if self.players.len() >= self.limits.players
                    || game.players >= self.limits.players_per_game
                {
                    return Some(Message::Refused(Refusal::Full));
                }
                self.enter(code, token, from, now_us)
            }
        };
        let game = self.games.get(&code)?;
        // The address in a home is of use only to those in the same home, and
        // no business of others.
        let same_home = customer(from) == customer(game.host);
        let caller = Message::Caller {
            number,
            token,
            player: from,
            near: near.filter(|_| same_home),
        };
        let _ = io.send_to(&caller.write(), game.host);
        Some(Message::Found {
            host: game.host,
            near: game.near.filter(|_| same_home),
        })
    }

    fn enter(&mut self, code: Code, token: Secret, from: SocketAddr, now_us: u64) -> u32 {
        while self.numbers.contains_key(&self.next_number) {
            self.next_number = self.next_number.wrapping_add(1);
        }
        let number = self.next_number;
        self.next_number = number.wrapping_add(1);
        let player = Player {
            number,
            code,
            token,
            heard_us: now_us,
        };
        self.players.insert(from, player);
        self.numbers.insert(number, from);
        if let Some(game) = self.games.get_mut(&code) {
            game.players += 1;
        }
        number
    }

    fn to_host(
        &mut self,
        io: &mut dyn Datagrams,
        datagram: &[u8],
        from: SocketAddr,
        now_us: u64,
    ) -> Option<Message<'static>> {
        let Some(player) = self.players.get_mut(&from) else {
            return Some(Message::Unknown);
        };
        player.heard_us = now_us;
        let game = self.games.get_mut(&player.code)?;
        let message = Message::PassOf(player.number, datagram).write();
        pass(
            io,
            &mut self.load,
            self.limits,
            game,
            &message,
            None,
            now_us,
        );
        None
    }

    fn to_player(
        &mut self,
        io: &mut dyn Datagrams,
        number: u32,
        datagram: &[u8],
        from: SocketAddr,
        now_us: u64,
    ) -> Option<Message<'static>> {
        let Some(code) = self.hosts.get(&from) else {
            return Some(Message::Unknown);
        };
        let game = self.games.get_mut(code)?;
        game.heard_us = now_us;
        let to = *self.numbers.get(&number)?;
        // A host reaches its own players and nobody else's.
        self.players.get(&to).filter(|p| p.code == *code)?;
        let message = Message::Pass(datagram).write();
        pass(
            io,
            &mut self.load,
            self.limits,
            game,
            &message,
            Some(to),
            now_us,
        );
        None
    }

    fn forget(&mut self, player: SocketAddr) {
        if let Some(player) = self.players.remove(&player) {
            self.numbers.remove(&player.number);
            if let Some(game) = self.games.get_mut(&player.code) {
                game.players -= 1;
            }
        }
    }

    /// The game with this code is over.
    fn end(&mut self, code: Code) {
        if let Some(game) = self.games.remove(&code)
            && self.hosts.get(&game.host) == Some(&code)
        {
            self.hosts.remove(&game.host);
        }
        let numbers = &mut self.numbers;
        self.players.retain(|_, player| {
            let stays = player.code != code;
            if !stays {
                numbers.remove(&player.number);
            }
            stays
        });
    }

    fn sweep(&mut self, now_us: u64) {
        let quiet = |heard_us: u64| now_us >= heard_us + QUIET_US;
        let players = self.players.iter().filter(|(_, p)| quiet(p.heard_us));
        #[expect(
            clippy::needless_collect,
            reason = "forgetting a player removes it from the map"
        )]
        for from in players.map(|(from, _)| *from).collect::<Vec<_>>() {
            self.forget(from);
        }
        let games = self.games.iter().filter(|(_, game)| quiet(game.heard_us));
        #[expect(
            clippy::needless_collect,
            reason = "ending a game removes it from the map"
        )]
        for code in games.map(|(code, _)| *code).collect::<Vec<_>>() {
            self.end(code);
        }
    }
}

/// Send `message` to a player of `game`, or to its host, if the game may.
fn pass(
    io: &mut dyn Datagrams,
    load: &mut Load,
    limits: Limits,
    game: &mut Game,
    message: &[u8],
    player: Option<SocketAddr>,
    now_us: u64,
) {
    let per_s = limits.bytes_per_s as f64;
    let bytes = (message.len() + HEADERS) as f64;
    if !(game.may_pass).take_many(bytes, per_s, per_s * BURST_S, now_us) {
        load.over_limit += 1;
        return;
    }
    if io.send_to(message, player.unwrap_or(game.host)).is_ok() {
        load.passed += 1;
        load.passed_bytes += message.len() as u64;
    }
}
