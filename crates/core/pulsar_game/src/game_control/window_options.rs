//! What a game's options menu asks of the window, over the project's settings,
//! and what the menu needs to know to offer it. For a standalone game: one in
//! the editor has no window of its own.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Mutex;

use super::{lock, GameControl};

/// How a window stands on its display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowMode {
    Windowed,
    /// A window without a border over the whole display, at the display's size.
    Borderless,
    /// The display is the game's, in a video mode of its own.
    Exclusive,
}

impl WindowMode {
    /// As scripts write it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Windowed => "Windowed",
            Self::Borderless => "Borderless",
            Self::Exclusive => "Exclusive",
        }
    }

    /// From [`Self::name`], in any case.
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Windowed, Self::Borderless, Self::Exclusive]
            .into_iter()
            .find(|mode| mode.name().eq_ignore_ascii_case(text.trim()))
    }
}

/// How the game's first window stands now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowState {
    pub mode: WindowMode,
    /// The picture's size in pixels.
    pub size: [u32; 2],
    pub vsync: bool,
    /// The display is sent HDR.
    pub hdr: bool,
    /// The window is on a display that has HDR on.
    pub hdr_available: bool,
}

/// How the game's first window is to stand ([`GameControl::set_window`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowRequest {
    pub mode: WindowMode,
    /// [`Display::name`]. While no display has it, the one the window is on.
    pub display: String,
    /// The picture's size in pixels. A borderless window has its display's
    /// size, an exclusive one the display's video mode nearest to this.
    pub size: [u32; 2],
}

/// A display of this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display {
    pub name: String,
    pub size: [u32; 2],
    /// 0 where the system does not say.
    pub refresh_millihertz: u32,
    pub primary: bool,
    /// The sizes of its video modes, each once, the smallest first.
    pub sizes: Vec<[u32; 2]>,
}

/// On, off, or not chosen: the project's setting applies.
#[derive(Default)]
struct Choice(AtomicU8);

impl Choice {
    const UNSET: u8 = 0;
    const OFF: u8 = 1;
    const ON: u8 = 2;

    fn set(&self, choice: Option<bool>) {
        let value = match choice {
            None => Self::UNSET,
            Some(false) => Self::OFF,
            Some(true) => Self::ON,
        };
        self.0.store(value, Ordering::SeqCst);
    }

    fn get(&self) -> Option<bool> {
        match self.0.load(Ordering::SeqCst) {
            Self::UNSET => None,
            set => Some(set == Self::ON),
        }
    }
}

/// The part of the shared state that is about the window.
#[derive(Default)]
pub(super) struct WindowOptions {
    /// Not yet taken by the host.
    request: Mutex<Option<WindowRequest>>,
    /// The newest request, followed or not: what an options menu saves.
    chosen: Mutex<Option<WindowRequest>>,
    state: Mutex<Option<WindowState>>,
    vsync: Choice,
    hdr: Choice,
    /// Frames a second while the window has no focus; 0 for no cap of its own.
    unfocused_cap: AtomicU32,
    unfocused: AtomicBool,
    displays: Mutex<Vec<Display>>,
    display: Mutex<String>,
}

/// The longest side a window is given, as large as a surface can be.
const LARGEST_SIDE: u32 = 16384;

impl GameControl {
    fn window_options(&self) -> &WindowOptions {
        &self.0.window
    }

    /// Change how the first window stands on its display. A size no display
    /// has is taken to the nearest a window can be.
    pub fn set_window(&self, mut request: WindowRequest) {
        request.size = request.size.map(|side| side.clamp(1, LARGEST_SIDE));
        *lock(&self.window_options().chosen) = Some(request.clone());
        *lock(&self.window_options().request) = Some(request);
    }

    /// The newest [`Self::set_window`] request, or `None` while the project's
    /// window applies.
    pub fn chosen_window(&self) -> Option<WindowRequest> {
        lock(&self.window_options().chosen).clone()
    }

    /// Leave the window, vsync and HDR to the project from the next start: nothing
    /// chosen so far is saved. The window stays as it is until then.
    pub(crate) fn forget_window_choices(&self) {
        *lock(&self.window_options().chosen) = None;
        self.window_options().vsync.set(None);
        self.window_options().hdr.set(None);
    }

    /// How the first window stands. `None` without a window.
    pub fn window_state(&self) -> Option<WindowState> {
        *lock(&self.window_options().state)
    }

    /// Show frames with the display's refresh, or as soon as they are done,
    /// over the project's `window.present_mode`.
    pub fn set_vsync(&self, on: bool) {
        self.window_options().vsync.set(Some(on));
    }

    /// What the game set, or `None` while the project's setting applies.
    pub fn vsync(&self) -> Option<bool> {
        self.window_options().vsync.get()
    }

    /// Send an HDR display HDR or not, over the project's `window.hdr_output`.
    /// It does nothing while the window's display has none.
    pub fn set_hdr(&self, on: bool) {
        self.window_options().hdr.set(Some(on));
    }

    /// What the game set, or `None` while the project's setting applies.
    pub fn hdr(&self) -> Option<bool> {
        self.window_options().hdr.get()
    }

    /// Cap the frame rate further while the window has no focus (0: no).
    pub fn set_unfocused_frame_rate_cap(&self, fps: u32) {
        self.window_options()
            .unfocused_cap
            .store(fps, Ordering::SeqCst);
    }

    pub fn unfocused_frame_rate_cap(&self) -> u32 {
        self.window_options().unfocused_cap.load(Ordering::SeqCst)
    }

    /// The machine's displays, as they were when the game started or
    /// [`Self::set_window`] was last followed. Empty without a window.
    pub fn displays(&self) -> Vec<Display> {
        lock(&self.window_options().displays).clone()
    }

    /// The name of the display the first window is on, also after the player
    /// moved it. Empty without a window.
    pub fn window_display(&self) -> String {
        lock(&self.window_options().display).clone()
    }

    /// Whether the game's window has the player's input. True without a window.
    pub fn has_focus(&self) -> bool {
        !self.window_options().unfocused.load(Ordering::SeqCst)
    }
}

/// The host's side.
#[cfg(feature = "client")]
impl GameControl {
    pub(crate) fn take_window_request(&self) -> Option<WindowRequest> {
        lock(&self.window_options().request).take()
    }

    pub(crate) fn set_window_state(&self, state: WindowState) {
        *lock(&self.window_options().state) = Some(state);
    }

    pub(crate) fn set_displays(&self, displays: Vec<Display>) {
        *lock(&self.window_options().displays) = displays;
    }

    pub(crate) fn set_window_display(&self, name: String) {
        *lock(&self.window_options().display) = name;
    }

    pub(crate) fn set_focus(&self, focused: bool) {
        self.window_options()
            .unfocused
            .store(!focused, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_is_the_projects_until_the_game_asks() {
        let control = GameControl::default();
        assert_eq!(control.vsync(), None);
        assert_eq!(control.hdr(), None);
        assert_eq!(control.unfocused_frame_rate_cap(), 0);
        assert!(control.has_focus());
        control.clone().set_vsync(false);
        assert_eq!(control.vsync(), Some(false));
        control.clone().set_vsync(true);
        assert_eq!(control.vsync(), Some(true));
        control.clone().set_hdr(true);
        assert_eq!(control.hdr(), Some(true));
        control.forget_window_choices();
        assert_eq!((control.vsync(), control.hdr()), (None, None));
        control.clone().set_unfocused_frame_rate_cap(30);
        assert_eq!(control.unfocused_frame_rate_cap(), 30);
    }

    #[cfg(feature = "client")]
    #[test]
    fn the_newest_window_request_is_followed_once() {
        let control = GameControl::default();
        let request = |mode| WindowRequest {
            mode,
            display: String::new(),
            size: [1280, 720],
        };
        assert_eq!(control.take_window_request(), None);
        control.set_window(request(WindowMode::Exclusive));
        control.set_window(request(WindowMode::Borderless));
        assert_eq!(
            control.take_window_request(),
            Some(request(WindowMode::Borderless))
        );
        assert_eq!(control.take_window_request(), None);
    }
}
