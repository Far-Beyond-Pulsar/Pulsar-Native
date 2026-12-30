//! Questions the editor asks of a game it started.
//!
//! A game the editor runs in a process of its own has a world no panel can
//! look into. A plugin says what it answers about it
//! ([`GameQuestionRegistration`]), and its panels [`ask`] each of the running
//! [`games`]. The game answers between two ticks, paused or not.
//!
//! Whoever starts a game [opens a line](open) and gives it [`LINE`]
//! (`pulsar_game_link` has the connection). A game that nobody gave one has no
//! line, and one its players got is not started with one.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use editor_task_queue::{spawn_thread, ThreadRole, ThreadSpec};
use engine_state::{EngineContext, ResourceHandle};
use pulsar_game_link::{Link, Listener};
use pulsar_scenedb::World;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::scene::SharedScene;
use crate::services::{game_play, script_debug};

/// The variable a game is started with that is to answer: what [`open`] says.
pub const LINE: &str = "PULSAR_GAME_LINE";

/// How often a line nobody asks anything over looks whether its game ended.
const LOOK: Duration = Duration::from_millis(500);
/// Longest wait for an answer. A game answers between two ticks, so one that
/// takes longer loads a level, or is stopped in a debugger.
const PATIENCE: Duration = Duration::from_secs(10);
/// Longest wait for the answer to [`game_play::QUESTION`]. The editor asks it
/// all along, also while a starting game builds its renderer, and the line of
/// a game that was given up on cannot be had again.
const PLAY_PATIENCE: Duration = Duration::from_secs(120);
/// Longest a starting game waits for the editor's greeting.
const GREETING: Duration = Duration::from_secs(2);

const ENDED: &str = "the game ended";

/// Something a plugin answers about the world of a running game.
pub struct GameQuestionRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): not asked
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`), and what
    /// [`ask`] names it by.
    pub name: &'static str,
    /// Called between two ticks on the game's thread: as short as a system.
    pub answer: fn(world: &mut World, question: Value) -> Answer,
}

/// What a game says, or why it does not.
pub type Answer = Result<Value, String>;

impl pulsar_plugins::Contribution for GameQuestionRegistration {
    const CATEGORY: &'static str = "game.question";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(GameQuestionRegistration);

#[derive(Debug, Serialize, Deserialize)]
struct Question {
    name: String,
    about: Value,
}

// The editor's end.

/// Told the answer, on the line's thread.
type Then = Box<dyn FnOnce(Answer) + Send>;

struct Connected {
    id: u64,
    name: String,
    /// The editor's own process runs it, so [`games`] leaves it out.
    in_editor: bool,
    /// The editor's Play started it.
    played: bool,
    asks: Sender<(Question, Then)>,
}

/// The editor's, also in a plugin library ([`EngineContext::shared`]).
#[derive(Default)]
struct Games {
    connected: Vec<Connected>,
    /// The id given last.
    last: u64,
}

impl Games {
    fn shared() -> ResourceHandle<Self> {
        EngineContext::shared()
    }

    fn forget(id: u64) {
        Self::shared().update(|games| games.connected.retain(|game| game.id != id));
    }
}

/// A running game that answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Game {
    /// Never another game's, also after this one ended.
    pub id: u64,
    pub name: String,
}

/// The running games that answer from a process of their own, the oldest
/// first: those whose world the editor cannot look into itself.
pub fn games() -> Vec<Game> {
    listed(false)
}

/// The games the editor's Play runs in a process of their own, the oldest
/// first: those the toolbar pauses and steps.
pub fn play_games() -> Vec<Game> {
    let games = Games::shared();
    let games = games.read();
    let played = games.connected.iter().filter(|game| game.played);
    let played = played.map(|game| Game {
        id: game.id,
        name: game.name.clone(),
    });
    played.collect()
}

/// Every game that answers, the one playing in the editor included.
pub fn all_games() -> Vec<Game> {
    listed(true)
}

fn listed(in_editor: bool) -> Vec<Game> {
    let games = Games::shared();
    let games = games.read();
    let connected = games
        .connected
        .iter()
        .filter(|game| in_editor || !game.in_editor);
    let connected = connected.map(|game| Game {
        id: game.id,
        name: game.name.clone(),
    });
    connected.collect()
}

/// Ask `game` the question `name` ([`GameQuestionRegistration::name`]).
/// `then` is told the answer on another thread, after those asked before.
pub fn ask(game: u64, name: &str, about: Value, then: impl FnOnce(Answer) + Send + 'static) {
    let question = Question {
        name: name.to_owned(),
        about,
    };
    let games = Games::shared();
    let asks = {
        let games = games.read();
        let mut connected = games.connected.iter();
        connected.find(|it| it.id == game).map(|it| it.asks.clone())
    };
    let then: Then = Box::new(then);
    let untold = match asks {
        Some(asks) => asks.send((question, then)).err().map(|unsent| unsent.0 .1),
        None => Some(then),
    };
    if let Some(then) = untold {
        then(Err(ENDED.to_owned()));
    }
}

/// A line games may connect to while this is kept. Those that did answer until
/// they end.
#[must_use = "games can connect only while this is kept"]
pub struct OpenLine {
    address: String,
    closed: Arc<AtomicBool>,
}

impl OpenLine {
    /// The variable to start the game with, and its value.
    pub fn variable(&self) -> (String, String) {
        (LINE.to_owned(), self.address.clone())
    }
}

impl Drop for OpenLine {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
    }
}

/// Listen for the game `name`, and for any copies started with it.
pub fn open(name: &str) -> std::io::Result<OpenLine> {
    listen(name, false, false)
}

/// [`open`] for the game the editor's Play runs: [`play_games`] lists it too.
pub fn open_for_play(name: &str) -> std::io::Result<OpenLine> {
    listen(name, false, true)
}

/// [`open`] for a game in the editor's own process: only [`all_games`] lists it.
pub fn open_in_editor(name: &str) -> std::io::Result<OpenLine> {
    listen(name, true, false)
}

fn listen(name: &str, in_editor: bool, played: bool) -> std::io::Result<OpenLine> {
    let listener = Listener::new()?;
    let line = OpenLine {
        address: listener.address()?,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let (name, closed) = (name.to_owned(), Arc::clone(&line.closed));
    spawn_thread(
        ThreadSpec::new("game line", ThreadRole::Io).owner("engine_backend"),
        move || {
            let is_closed = || closed.load(Ordering::Acquire);
            for copy in 1.. {
                let Some(link) = listener.wait(&is_closed) else {
                    return;
                };
                let name = match copy {
                    1 => name.clone(),
                    _ => format!("{name} {copy}"),
                };
                let started = spawn_thread(
                    ThreadSpec::new("game answers", ThreadRole::Io).owner("engine_backend"),
                    move || follow(link, name, in_editor, played),
                );
                if let Err(error) = started {
                    tracing::warn!("A running game cannot be asked: {error}");
                }
            }
        },
    )?;
    Ok(line)
}

/// Pass questions to a game, and its answers back, until it ends.
fn follow(mut link: Link, name: String, in_editor: bool, played: bool) {
    let (asks, asked) = std::sync::mpsc::channel::<(Question, Then)>();
    let id = Games::shared().update(|games| {
        games.last += 1;
        let id = games.last;
        games.connected.push(Connected {
            id,
            name,
            in_editor,
            played,
            asks,
        });
        id
    });
    let _ = link.set_patience(Some(PATIENCE));
    // The greeting: what the debugger wants, so a game stops also in what it
    // runs first ([`EditorLine::connect_to`] waits for it).
    let greeting = Question {
        name: script_debug::QUESTION.to_owned(),
        about: script_debug::greeting(),
    };
    if let Err(error) = link.say(&greeting).and_then(|()| link.hear::<Answer>()) {
        tracing::debug!("a running game did not take the greeting: {error}");
        Games::forget(id);
    }
    loop {
        match asked.recv_timeout(LOOK) {
            Ok((question, then)) => {
                let patience = match question.name.as_str() {
                    game_play::QUESTION => PLAY_PATIENCE,
                    _ => PATIENCE,
                };
                let _ = link.set_patience(Some(patience));
                let answer = link.say(&question).and_then(|()| link.hear::<Answer>());
                match answer {
                    Ok(Some(answer)) => then(answer),
                    // A late answer would be taken for the next one's.
                    broken => {
                        let why = match broken {
                            Err(error) => format!("the game does not answer: {error}"),
                            Ok(_) => ENDED.to_owned(),
                        };
                        tracing::debug!(question = question.name, "{why}");
                        Games::forget(id);
                        then(Err(why));
                        break;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) if !link.is_gone() => {}
            Err(_) => break,
        }
    }
    Games::forget(id);
    for (_, then) in asked.try_iter() {
        then(Err(ENDED.to_owned()));
    }
}

// The game's end.

/// The game's connection to the editor that started it.
pub struct EditorLine {
    /// Read and answered on a thread of its own, so a tick only looks.
    questions: Receiver<(Question, Sender<Answer>)>,
    /// What the editor said first, until [`take_greeting`](Self::take_greeting).
    greeting: Option<Value>,
    /// The editor closed the line.
    gone: AtomicBool,
}

impl EditorLine {
    /// Connect to the editor that started this game; `None` when none did, or
    /// it cannot be reached.
    pub fn connect() -> Option<Self> {
        let address = std::env::var(LINE).ok()?;
        // Not for the programs the game starts.
        std::env::remove_var(LINE);
        Self::connect_to(&address)
            .inspect_err(|error| tracing::warn!("The editor cannot ask this game: {error}"))
            .ok()
    }

    /// Connect to the line at `address` ([`OpenLine::variable`]) and wait
    /// for the editor's greeting.
    pub fn connect_to(address: &str) -> std::io::Result<Self> {
        let mut link = Link::connect(address)?;
        let (ask, questions) = std::sync::mpsc::channel();
        spawn_thread(
            ThreadSpec::new("editor's questions", ThreadRole::Service).owner("engine_backend"),
            move || {
                while let Ok(Some(question)) = link.hear::<Question>() {
                    let (tell, told) = std::sync::mpsc::channel();
                    if ask.send((question, tell)).is_err() {
                        return;
                    }
                    let Ok(answer) = told.recv() else {
                        return;
                    };
                    if link.say(&answer).is_err() {
                        return;
                    }
                }
            },
        )?;
        let greeting = match questions.recv_timeout(GREETING) {
            Ok((question, tell)) => {
                let _ = tell.send(Ok(Value::Null));
                Some(question.about)
            }
            Err(_) => None,
        };
        Ok(Self {
            questions,
            greeting,
            gone: AtomicBool::new(false),
        })
    }

    /// The editor's greeting, once ([`script_debug`]).
    pub fn take_greeting(&mut self) -> Option<Value> {
        self.greeting.take()
    }

    /// The editor closed the line; known after [`answer`](Self::answer).
    pub fn is_gone(&self) -> bool {
        self.gone.load(Ordering::Acquire)
    }

    /// Answer what was asked since the last tick. Takes the scene only when
    /// something was.
    pub fn answer(&self, scene: &SharedScene) {
        self.answer_with(scene, |_, _| None);
    }

    /// [`answer`](Self::answer), with `host` first: what it returns `None`
    /// for goes to the plugins' questions. `host` is called without a lock on
    /// the scene.
    pub fn answer_with(
        &self,
        scene: &SharedScene,
        mut host: impl FnMut(&str, &Value) -> Option<Answer>,
    ) {
        loop {
            let (question, tell) = match self.questions.try_recv() {
                Ok(asked) => asked,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.gone.store(true, Ordering::Release);
                    break;
                }
            };
            if let Some(answer) = host(&question.name, &question.about) {
                let _ = tell.send(answer);
                continue;
            }
            let mut questions = pulsar_plugins::registered::<GameQuestionRegistration>();
            let known = questions.find(|known| known.name == question.name);
            let answer = match known {
                Some(known) => (known.answer)(&mut scene.write().world, question.about),
                None => Err(format!("this game has no answer to {:?}", question.name)),
            };
            let _ = tell.send(answer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    inventory::submit! {
        GameQuestionRegistration {
            origin: pulsar_plugins::origin!(),
            name: "test.count",
            answer: |world, about| {
                let more = about.as_u64().ok_or("not a number")?;
                for _ in 0..more {
                    world.spawn();
                }
                Ok(more.into())
            },
        }
    }

    fn until<T>(what: impl Fn() -> Option<T>) -> T {
        let started = std::time::Instant::now();
        loop {
            if let Some(found) = what() {
                return found;
            }
            assert!(started.elapsed() < PATIENCE, "it takes too long");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_game_answers_what_its_plugins_know_until_it_ends() {
        let line = open("Maze").unwrap();
        let game = EditorLine::connect_to(&line.variable().1).unwrap();
        let id = until(|| games().iter().find(|it| it.name == "Maze").map(|it| it.id));
        let scene: SharedScene = Arc::new(parking_lot::RwLock::new(crate::scene::new_scene()));

        let (tell, told) = std::sync::mpsc::channel();
        let ask = |name: &str, about: Value| {
            let tell = tell.clone();
            super::ask(id, name, about, move |answer| tell.send(answer).unwrap());
        };
        ask("test.count", 3.into());
        ask("test.count", "three".into());
        ask("test.nothing", Value::Null);
        let mut answers = Vec::new();
        while answers.len() < 3 {
            game.answer(&scene);
            answers.extend(told.try_iter());
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(answers[0], Ok(3.into()));
        assert_eq!(answers[1], Err("not a number".into()));
        assert!(answers[2].is_err());

        drop(game);
        ask("test.count", 1.into());
        assert!(told.recv_timeout(PATIENCE).unwrap().is_err());
        until(|| games().iter().all(|it| it.id != id).then_some(()));
        ask("test.count", 1.into());
        assert!(told.recv_timeout(PATIENCE).unwrap().is_err());
    }
}
