//! The page's module: a game that joins.

use pulsar_game::tick::TickLoop;
use wasm_bindgen::prelude::*;

use crate::seen::{game, Seen};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console)]
    fn error(line: &str);
}

/// What a game's entry does first in a browser (the web platform plugin).
fn begin() {
    unsafe extern "C" {
        fn __wasm_call_ctors();
    }
    // SAFETY: the linker's own function, called once, before anything reads a
    // registration.
    unsafe { __wasm_call_ctors() };
    std::panic::set_hook(Box::new(|panic| error(&panic.to_string())));
    let _ends_nothing = pulsar_game::log::start();
    profiling_impl::install_static();
    scenedb_impl::install_static();
}

/// A player in this page.
#[wasm_bindgen]
pub struct Player {
    game: TickLoop,
}

#[wasm_bindgen]
impl Player {
    /// Join the server at `address`: `host:port`, or `host:port#hash`. Once in
    /// a page.
    pub fn join(address: &str, password: Option<String>) -> Result<Player, JsError> {
        begin();
        let mut game = game();
        game.connect(address, password.as_deref())
            .map_err(|error| JsError::new(&error))?;
        Ok(Self { game })
    }

    /// One step of the game.
    pub fn step(&mut self) {
        self.game.tick_once();
    }

    /// What the player sees, as JSON (`Seen`).
    pub fn seen(&self) -> String {
        serde_json::to_string(&Seen::by(&self.game)).unwrap_or_default()
    }

    /// Say goodbye.
    pub fn leave(mut self) {
        self.game.end_session();
    }
}
