//! The page's module: a game that joins.

use std::io::Write;

use pulsar_game::tick::TickLoop;
use wasm_bindgen::prelude::*;

use crate::seen::{game, Seen};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console)]
    fn log(line: &str);
    #[wasm_bindgen(js_namespace = console)]
    fn error(line: &str);
}

/// The engine's log, in the browser's console.
struct Console(Vec<u8>);

impl Write for Console {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        log(String::from_utf8_lossy(&self.0).trim_end());
    }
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
