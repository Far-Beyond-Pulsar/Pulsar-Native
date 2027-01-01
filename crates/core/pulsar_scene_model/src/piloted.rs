//! A character that a player controls over a network.
//!
//! The server decides where the character is, and the player must not wait for
//! it. So both machines play the character by the same numbered [`Step`]s,
//! each [`STEP_SECONDS`] long and made from the same rounded [`Ask`]s:
//!
//! * the player's machine is ahead: it plays each ask at once and sends it;
//! * the server follows: it plays the asks as they come, at no more than the
//!   pace of its own clock, and tells how the character [`Stand`]s after each;
//! * where that is not how it stood here after the same step, the player's
//!   machine goes back to it and plays the steps since again.
//!
//! [`Piloted`] on the object is where the three who do this meet, and none of
//! them knows the others: the network brings and takes asks and stands, the
//! character makes an ask a step, and the simulation plays the steps.

use std::collections::VecDeque;

/// How long one step is, on every machine.
pub const STEP_SECONDS: f32 = 1.0 / 60.0;

/// Most steps the player's machine makes up for after a hitch.
const MAX_AT_ONCE: u32 = 8;
/// Asks the player's machine keeps, at most: those the server has not
/// answered. Without an answer for so long there is nothing to go back to.
const MAX_KEPT: usize = 240;
/// Asks that wait on the server, at most. When more come late at once the
/// oldest are left out, so the character does not lag behind its player.
const MAX_WAITING: usize = 32;
/// The server plays asks this much faster than its clock, so a player whose
/// clock is a little ahead does not fall behind.
const PACE: f32 = 1.05;
/// Time without asks a player may catch up on at once, in seconds.
const MAX_CREDIT: f32 = 0.5;
/// After so long without an ask the server lets the character stand (and
/// fall), in seconds.
const PATIENCE: f32 = 0.25;
/// Two stands this near are one, in metres and metres per second.
const SAME_PLACE: f32 = 0.01;
const SAME_SPEED: f32 = 0.1;
/// Two stances are one when their product is more than this: within a degree.
const SAME_TURN: f32 = 0.999_96;

/// What a player asks of their character for one step, rounded as it is sent.
/// Whatever bytes it is read from, it is one a player could make.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ask {
    direction: [i16; 2],
    yaw: i16,
    pitch: i16,
    flags: u8,
}

const JUMP: u8 = 1;
const CROUCH: u8 = 2;
const SPRINT: u8 = 4;

/// What a player holds down for one step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub jump: bool,
    pub crouch: bool,
    pub sprint: bool,
}

fn round(value: f32, full: f32) -> i16 {
    // A float to an integer keeps to the integer's range; not a number is 0.
    (value / full * f32::from(i16::MAX)).round() as i16
}

fn widen(value: i16, full: f32) -> f32 {
    f32::from(value) / f32::from(i16::MAX) * full
}

impl Ask {
    pub const BYTES: usize = 9;

    /// Walk along `direction` (over the ground, at most 1 long), looking
    /// along `yaw` and `pitch` (degrees), all as if it stood level
    /// ([`Stance`](crate::motion::Stance)).
    pub fn new(direction: [f32; 3], yaw: f32, pitch: f32, held: Held) -> Self {
        Self {
            direction: [direction[0], direction[2]].map(|axis| round(axis, 1.0)),
            yaw: round((yaw + 180.0).rem_euclid(360.0) - 180.0, 180.0),
            pitch: round(pitch, 90.0),
            flags: u8::from(held.jump) * JUMP
                + u8::from(held.crouch) * CROUCH
                + u8::from(held.sprint) * SPRINT,
        }
    }

    pub fn direction(&self) -> [f32; 3] {
        let [x, z] = self.direction.map(|axis| widen(axis, 1.0));
        let length = x.hypot(z).max(1.0);
        [x / length, 0.0, z / length]
    }

    pub fn yaw(&self) -> f32 {
        widen(self.yaw, 180.0)
    }

    pub fn pitch(&self) -> f32 {
        widen(self.pitch, 90.0)
    }

    pub fn jump(&self) -> bool {
        self.flags & JUMP != 0
    }

    pub fn crouch(&self) -> bool {
        self.flags & CROUCH != 0
    }

    pub fn sprint(&self) -> bool {
        self.flags & SPRINT != 0
    }

    /// The same view, asking for nothing.
    fn still(self) -> Self {
        Self {
            direction: [0; 2],
            flags: self.flags & CROUCH,
            ..self
        }
    }

    /// The same, asked again: a jump is asked for once.
    fn again(self) -> Self {
        Self {
            flags: self.flags & !JUMP,
            ..self
        }
    }

    pub fn to_bytes(self) -> [u8; Self::BYTES] {
        let mut bytes = [0; Self::BYTES];
        let [x, z] = self.direction;
        for (to, value) in bytes.chunks_mut(2).zip([x, z, self.yaw, self.pitch]) {
            to.copy_from_slice(&value.to_le_bytes());
        }
        bytes[8] = self.flags;
        bytes
    }

    pub fn from_bytes(bytes: [u8; Self::BYTES]) -> Self {
        let short = |at: usize| i16::from_le_bytes([bytes[at], bytes[at + 1]]);
        Self {
            direction: [short(0), short(2)],
            yaw: short(4),
            pitch: short(6),
            flags: bytes[8],
        }
    }
}

/// What the character makes of an [`Ask`]: how its controller moves for one
/// step.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Step {
    pub number: u32,
    /// Where it goes over the ground, x and z as if it stood level, at most 1
    /// long.
    pub direction: [f32; 2],
    /// Metres per second in full, standing and crouched.
    pub speed: f32,
    pub crouched_speed: f32,
    /// Where it goes where it swims, metres per second: x, up and z as if it
    /// stood level.
    pub swim: [f32; 3],
    /// How fast it gets to that speed, metres per second squared.
    pub acceleration: f32,
    /// The upward speed it jumps with if it stands on something; 0 for none.
    pub jump: f32,
    pub crouch: bool,
    /// How far its animation takes it in this step, besides where it goes:
    /// metres, x, up and z as if it stood level
    /// ([`Drawn`](crate::motion::Drawn)). Each machine says what its own
    /// animation does; where they differ, the server's stand corrects it.
    pub drawn: [f32; 3],
    /// The capsule's height it asks for, and what it has standing.
    pub height: f32,
    pub standing_height: f32,
}

/// How something goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gait {
    Walks,
    Crouches,
    Swims,
}

impl Step {
    /// Its speed over the ground after the step, `now` before.
    pub fn velocity(&self, now: [f32; 2], gait: Gait) -> [f32; 2] {
        let over_ground = |speed: f32| self.direction.map(|axis| axis * speed);
        let wanted = match gait {
            Gait::Walks => over_ground(self.speed),
            Gait::Crouches => over_ground(self.crouched_speed),
            Gait::Swims => [self.swim[0], self.swim[2]],
        };
        speed_toward(now, wanted, self.acceleration * STEP_SECONDS)
    }
}

/// `current` brought toward `target` by at most `max_step`.
pub fn speed_toward(current: [f32; 2], target: [f32; 2], max_step: f32) -> [f32; 2] {
    let left = [target[0] - current[0], target[1] - current[1]];
    let length = left[0].hypot(left[1]);
    if length <= max_step {
        return target;
    }
    let part = max_step / length;
    [current[0] + left[0] * part, current[1] + left[1] * part]
}

/// How a character's controller stands after a step.
///
/// It stands in the world, in a frame that moves through it (the inside of a
/// ship), or on ground that moves (a planet). The two machines show such a frame at different places, so what
/// is in one is said in the frame's own axes: then both mean the same spot,
/// and a step played again gives what it gave before.
///
/// **Limit.** A parent that moves and is neither such ground nor a physics grid
/// is no such frame: what stands on it is said in the world. The two machines show it at different
/// times, so on a fast one every answer sets the player back. A physics grid on
/// it avoids that.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stand {
    /// The frame it stands in, by a number that is the same on every machine;
    /// none: the world.
    pub frame: Option<u64>,
    /// Where it is, in the axes of `frame`.
    pub position: [f64; 3],
    /// Its [`Stance`](crate::motion::Stance) in the axes of `frame`, x, y, z
    /// and w; none: level there.
    pub stance: Option<[f32; 4]>,
    /// Its speed over the ground, x and z as if it stood level, metres per
    /// second.
    pub velocity: [f32; 2],
    /// Upward speed, metres per second.
    pub vertical: f32,
    /// The speed it keeps in the air besides what it walks by, x and z as if
    /// it stood level, metres per second: what is left of a jump once up has
    /// turned under it, or of the platform it left. Zero on the ground.
    pub drift: [f32; 2],
    pub grounded: bool,
    /// The capsule's height.
    pub height: f32,
    /// How deep its feet sink in soft ground, metres: it goes slower for it.
    /// Two machines may differ in it for a moment, as each works out its own
    /// ground beside the game; what comes of that shows in `position`.
    pub sinks: f32,
}

impl Stand {
    /// Whether going on from `other` leads to the same place.
    fn is_as(&self, other: &Self) -> bool {
        let near = |a: f32, b: f32, by: f32| (a - b).abs() <= by;
        let apart = |axis: usize| (self.position[axis] - other.position[axis]) as f32;
        self.frame == other.frame
            && (0..3).all(|axis| near(apart(axis), 0.0, SAME_PLACE))
            && self.is_turned_as(other)
            && (0..2).all(|axis| near(self.velocity[axis], other.velocity[axis], SAME_SPEED))
            && near(self.vertical, other.vertical, SAME_SPEED)
            && (0..2).all(|axis| near(self.drift[axis], other.drift[axis], SAME_SPEED))
            && near(self.height, other.height, SAME_PLACE)
            && self.grounded == other.grounded
    }

    fn is_turned_as(&self, other: &Self) -> bool {
        let turn = |stand: &Self| stand.stance.unwrap_or([0.0, 0.0, 0.0, 1.0]);
        let dot: f32 = turn(self).iter().zip(turn(other)).map(|(a, b)| a * b).sum();
        dot.abs() > SAME_TURN
    }
}

/// What the simulation does next with a piloted controller.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Orders {
    /// Which time it went back ([`Piloted::finish`] wants it).
    pub branch: u32,
    /// Start from here, not from where it is: what it did since was wrong.
    pub back_to: Option<Stand>,
    /// In order. Those that were played before are played again.
    pub steps: Vec<Step>,
}

/// On the object of a character that a player controls over a network.
#[derive(Clone, Debug, Default)]
pub struct Piloted {
    /// This is the player's machine.
    ahead: bool,
    /// The player's machine: those the server has not answered. The server:
    /// those that are still to be played.
    asks: VecDeque<(u32, Ask)>,
    /// The number of the newest ask made or heard.
    newest: u32,
    /// The last one played, and its number.
    played: (u32, Ask),
    /// The player's machine: time no step was made for. The server: time it
    /// may play asks for.
    time: f32,
    /// Since the last ask was played.
    silence: f32,
    /// The steps of `asks` (the player's machine).
    steps: VecDeque<Step>,
    orders: Orders,
    /// How it stood after each step; the newest last.
    stood: VecDeque<(u32, Stand)>,
    /// The newest number the server answered.
    answered: u32,
}

impl Piloted {
    /// On the player's machine.
    pub fn ahead() -> Self {
        Self {
            ahead: true,
            ..Self::default()
        }
    }

    /// On the server.
    pub fn followed() -> Self {
        Self {
            time: PATIENCE,
            ..Self::default()
        }
    }

    /// On the server that has the character now: it goes on after step
    /// `number`, as it stood on another one.
    pub fn followed_from(number: u32, stand: Stand) -> Self {
        Self {
            newest: number,
            played: (number, Ask::default()),
            orders: Orders {
                branch: 1,
                back_to: Some(stand),
                steps: Vec::new(),
            },
            ..Self::followed()
        }
    }

    // ---- the network ----

    /// What the server has not answered, oldest first (the player's machine).
    pub fn unanswered(
        &self,
    ) -> impl DoubleEndedIterator<Item = (u32, Ask)> + ExactSizeIterator + Clone + '_ {
        self.asks.iter().copied()
    }

    /// Asks came, the first of them numbered `first` (the server). Those it
    /// has are sent again until it answers.
    pub fn hear(&mut self, first: u32, asks: impl IntoIterator<Item = Ask>) {
        for (number, ask) in (first..=u32::MAX).zip(asks) {
            if number > self.newest {
                self.newest = number;
                self.asks.push_back((number, ask));
            }
        }
        while self.asks.len() > MAX_WAITING {
            self.asks.pop_front();
        }
    }

    /// How it stands after the last step that was played, and its number.
    pub fn stand(&self) -> Option<(u32, Stand)> {
        self.stood.back().copied()
    }

    /// The server says how it stood after step `number` (the player's
    /// machine). Whether that was not so here: then it is played again from
    /// there.
    pub fn answer(&mut self, number: u32, stand: Stand) -> bool {
        if number <= self.answered || number > self.newest {
            return false;
        }
        self.answered = number;
        while self.asks.front().is_some_and(|(n, _)| *n <= number) {
            self.asks.pop_front();
        }
        while self.steps.front().is_some_and(|step| step.number <= number) {
            self.steps.pop_front();
        }
        while self.stood.front().is_some_and(|(n, _)| *n < number) {
            self.stood.pop_front();
        }
        match self.stood.front() {
            Some((n, here)) if *n == number && here.is_as(&stand) => return false,
            // It was not played here yet, or a step was left out here.
            None => return false,
            _ => {}
        }
        self.stood.clear();
        self.orders = Orders {
            branch: self.orders.branch + 1,
            back_to: Some(stand),
            steps: self.steps.iter().copied().collect(),
        };
        true
    }

    /// Whether the simulation moves it by its steps: then nothing else says
    /// where it is.
    pub fn walks(&self) -> bool {
        self.answered > 0
    }

    // ---- the character ----

    /// Whether this is the player's machine.
    pub fn is_ahead(&self) -> bool {
        self.ahead
    }

    /// The last ask that was played (the server).
    pub fn played(&self) -> Ask {
        self.played.1
    }

    /// The asks to make steps of now, `seconds` after the last time, each with
    /// its number. On the player's machine that is what they ask now, `ask`.
    pub fn next_asks(&mut self, seconds: f32, ask: Ask) -> Vec<(u32, Ask)> {
        if self.ahead {
            self.make(seconds, ask)
        } else {
            self.follow(seconds)
        }
    }

    fn make(&mut self, seconds: f32, mut ask: Ask) -> Vec<(u32, Ask)> {
        self.time += seconds.max(0.0);
        // A little less is a step too: a frame may be 1/60 s but for rounding.
        let due = (self.time / STEP_SECONDS + 0.01).floor();
        self.time = (self.time - due * STEP_SECONDS).max(0.0);
        let mut made = Vec::new();
        for _ in 0..(due as u32).min(MAX_AT_ONCE) {
            self.newest += 1;
            made.push((self.newest, ask));
            self.asks.push_back((self.newest, ask));
            ask = ask.again();
        }
        while self.asks.len() > MAX_KEPT {
            self.asks.pop_front();
        }
        made
    }

    fn follow(&mut self, seconds: f32) -> Vec<(u32, Ask)> {
        self.time = (self.time + seconds.max(0.0) * PACE).min(MAX_CREDIT);
        self.silence += seconds;
        let mut due = Vec::new();
        while self.time >= STEP_SECONDS {
            let Some(next) = self.asks.pop_front() else {
                break;
            };
            self.time -= STEP_SECONDS;
            self.silence = 0.0;
            self.played = next;
            due.push(next);
        }
        if self.silence > PATIENCE {
            // What it does now is no time the player can make up for later.
            let (number, ask) = self.played;
            let steps = (seconds / STEP_SECONDS).round().max(1.0) as u32;
            due.extend((0..steps.min(MAX_AT_ONCE)).map(|_| (number, ask.still())));
            self.time = PATIENCE;
        }
        due
    }

    /// The character made a step of an ask.
    pub fn step(&mut self, step: Step) {
        if self.ahead {
            self.steps.push_back(step);
            while self.steps.len() > MAX_KEPT {
                self.steps.pop_front();
            }
        }
        self.orders.steps.push(step);
        // Nothing simulates it.
        if self.orders.steps.len() > MAX_KEPT {
            self.orders.steps.remove(0);
        }
    }

    // ---- the simulation ----

    /// What to do now.
    pub fn take_orders(&mut self) -> Orders {
        let branch = self.orders.branch;
        std::mem::replace(
            &mut self.orders,
            Orders {
                branch,
                ..Orders::default()
            },
        )
    }

    /// It stood like this after each of those steps.
    pub fn finish(&mut self, branch: u32, stood: impl IntoIterator<Item = (u32, Stand)>) {
        // What it did before it went back is wrong.
        if branch == self.orders.branch {
            self.stood.extend(stood);
            while self.stood.len() > MAX_KEPT {
                self.stood.pop_front();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JUMPS: Held = Held {
        jump: true,
        crouch: false,
        sprint: false,
    };

    /// A simulation: it walks over flat ground, with a wall at x = 5.
    #[derive(Default)]
    struct Ground {
        at: Stand,
    }

    impl Ground {
        fn run(&mut self, piloted: &mut Piloted) {
            let orders = piloted.take_orders();
            self.at = orders.back_to.unwrap_or(self.at);
            let stood = orders.steps.iter().map(|step| {
                self.at.velocity = step.velocity(self.at.velocity, Gait::Walks);
                self.at.position[0] += f64::from(self.at.velocity[0] * STEP_SECONDS);
                self.at.position[2] += f64::from(self.at.velocity[1] * STEP_SECONDS);
                self.at.position[0] = self.at.position[0].min(5.0);
                (step.number, self.at)
            });
            let stood: Vec<_> = stood.collect();
            piloted.finish(orders.branch, stood);
        }
    }

    fn walk(piloted: &mut Piloted, ground: &mut Ground, ask: Ask) {
        for (number, ask) in piloted.next_asks(STEP_SECONDS, ask) {
            let [x, _, z] = ask.direction();
            piloted.step(Step {
                number,
                direction: [x, z],
                speed: 4.0,
                acceleration: 20.0,
                ..Step::default()
            });
        }
        ground.run(piloted);
    }

    fn east(speed: f32) -> Ask {
        Ask::new([speed, 0.0, 0.0], 30.0, -10.0, Held::default())
    }

    #[test]
    fn an_ask_is_one_whatever_it_is_read_from() {
        let ask = Ask::new([0.6, 9.0, -0.8], 190.0, 45.0, JUMPS);
        assert_eq!(Ask::from_bytes(ask.to_bytes()), ask);
        assert!((ask.yaw() + 170.0).abs() < 0.01 && (ask.pitch() - 45.0).abs() < 0.01);
        assert!((ask.direction()[2] + 0.8).abs() < 0.001 && ask.direction()[1] == 0.0);
        assert!(ask.jump() && !ask.crouch() && !ask.sprint());
        for byte in 0..=u8::MAX {
            let forged = Ask::from_bytes([byte; Ask::BYTES]);
            let [x, _, z] = forged.direction();
            assert!(x.hypot(z) <= 1.001, "{forged:?}");
            assert!(forged.yaw().abs() <= 180.1 && forged.pitch().abs() <= 90.1);
        }
        let nothing = Ask::new([f32::NAN; 3], f32::NAN, f32::INFINITY, Held::default());
        assert_eq!(nothing.direction(), [0.0; 3]);
        assert_eq!(nothing.yaw(), 0.0);
    }

    /// The server is 6 steps away and one datagram in four is lost. Something
    /// pushes the character there, and nobody told the player.
    #[test]
    fn both_machines_agree_after_a_push_and_losses() {
        let (mut here, mut there) = (Piloted::ahead(), Piloted::followed());
        let (mut ground, mut servers) = (Ground::default(), Ground::default());
        let (mut up, mut down) = (VecDeque::new(), VecDeque::new());
        let mut corrected = 0;
        for tick in 0..400_u32 {
            let speed = if (tick / 50) % 2 == 0 { 0.5 } else { -0.25 };
            walk(&mut here, &mut ground, east(speed));
            up.push_back((tick % 4 != 0).then(|| here.unanswered().collect::<Vec<_>>()));
            if up.len() > 6 {
                if let Some(asks) = up.pop_front().flatten() {
                    there.hear(asks[0].0, asks.iter().map(|(_, ask)| *ask));
                }
            }
            if tick == 100 {
                servers.at.position[2] += 0.5;
            }
            walk(&mut there, &mut servers, Ask::default());
            down.push_back((tick % 4 != 1).then(|| there.stand()).flatten());
            if down.len() > 6 {
                if let Some((number, stand)) = down.pop_front().flatten() {
                    corrected += u32::from(here.answer(number, stand));
                    if tick > 150 {
                        let place = (ground.at.position[2] - 0.5).abs();
                        assert!(place < 0.001, "tick {tick}: {place}");
                    }
                }
            }
        }
        assert_eq!(corrected, 1, "the push, and nothing else");
        assert!(here.unanswered().len() < 20);
        // Both stop: they stand in one place.
        for _ in 0..30 {
            walk(&mut here, &mut ground, east(0.0));
            let asks: Vec<_> = here.unanswered().collect();
            there.hear(asks[0].0, asks.iter().map(|(_, ask)| *ask));
            walk(&mut there, &mut servers, Ask::default());
        }
        assert!(ground.at.is_as(&servers.at));
    }

    #[test]
    fn the_same_spot_of_another_frame_is_another_stand() {
        let world = Stand::default();
        let aboard = Stand {
            frame: Some(7),
            ..world
        };
        assert!(aboard.is_as(&aboard) && !aboard.is_as(&world) && !world.is_as(&aboard));
    }

    #[test]
    fn speed_comes_and_goes_a_step_at_a_time_and_arrives() {
        let mut speed = [0.0, 0.0];
        for _ in 0..3 {
            speed = speed_toward(speed, [3.0, 4.0], 2.0);
        }
        assert_eq!(speed, [3.0, 4.0]);
        let [x, z] = speed_toward(speed, [0.0, 0.0], 2.0);
        assert!((x - 1.8).abs() < 1e-5 && (z - 2.4).abs() < 1e-5);
    }

    #[test]
    fn a_player_cannot_go_faster_than_the_servers_clock() {
        let mut there = Piloted::followed();
        let mut ground = Ground::default();
        // Three times as many asks as there is time, for ten seconds.
        let mut number = 1;
        for _ in 0..600 {
            there.hear(number, [east(-1.0); 3]);
            number += 3;
            walk(&mut there, &mut ground, Ask::default());
        }
        let distance = -ground.at.position[0];
        assert!(
            distance < f64::from(4.0 * 10.0 * PACE + 4.0 * MAX_CREDIT),
            "{distance}"
        );
        assert!(distance > 39.0, "{distance}");
    }

    #[test]
    fn a_silent_players_character_goes_on_falling() {
        let mut there = Piloted::followed();
        let held = Held {
            crouch: true,
            ..JUMPS
        };
        there.hear(1, [Ask::new([1.0, 0.0, 0.0], 0.0, 0.0, held)]);
        let first = there.next_asks(STEP_SECONDS, Ask::default());
        assert_eq!(first.len(), 1);
        let mut silent = Vec::new();
        for _ in 0..30 {
            silent.extend(there.next_asks(STEP_SECONDS, Ask::default()));
        }
        assert!((10..20).contains(&silent.len()), "{}", silent.len());
        for (number, ask) in silent {
            assert_eq!((number, ask.direction()), (1, [0.0; 3]));
            assert!(!ask.jump() && ask.crouch());
        }
        // Late asks are left out rather than caught up with for long.
        there.hear(2, [east(1.0); 100]);
        assert_eq!(there.asks.len(), MAX_WAITING);
    }

    #[test]
    fn a_jump_is_asked_for_once() {
        let mut here = Piloted::ahead();
        let jump = Ask::new([0.0; 3], 0.0, 0.0, JUMPS);
        assert!(here.next_asks(0.004, jump).is_empty(), "no step is due");
        let asks = here.next_asks(0.050, jump);
        let jumps: Vec<bool> = asks.iter().map(|(_, ask)| ask.jump()).collect();
        assert_eq!(jumps, [true, false, false]);
        assert_eq!(asks.last().map(|(number, _)| *number), Some(3));
    }
}
