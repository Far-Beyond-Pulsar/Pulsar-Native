//! The pointer as the capture tests see it: the calls `capture` makes, on a recorded state, so a
//! test never moves or locks the real cursor. One per thread.

// Some calls are only made on Windows.
#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use gpui::Window;
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    End,
}

#[derive(Clone, Debug)]
pub struct State {
    pub cursor: (i32, i32),
    pub locked: bool,
    pub hidden: bool,
    pub relative: bool,
    pub maintained_vk: i32,
    raw: bool,
    lock_fails: bool,
    lost: bool,
    delta: (f32, f32),
    calls: Vec<Call>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            cursor: (300, 200),
            locked: false,
            hidden: false,
            relative: false,
            maintained_vk: 0,
            raw: true,
            lock_fails: false,
            lost: false,
            delta: (0.0, 0.0),
            calls: Vec::new(),
        }
    }
}

thread_local!(static STATE: RefCell<State> = RefCell::new(State::default()));

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|state| f(&mut state.borrow_mut()))
}

pub fn reset() {
    with(|s| *s = State::default());
}
pub fn state() -> State {
    with(|s| s.clone())
}
pub fn calls(call: Call) -> usize {
    with(|s| s.calls.iter().filter(|c| **c == call).count())
}
pub fn set_raw(raw: bool) {
    with(|s| s.raw = raw);
}
pub fn fail_lock() {
    with(|s| s.lock_fails = true);
}
pub fn lose_capture() {
    with(|s| s.lost = true);
}
pub fn move_cursor(to: (i32, i32)) {
    with(|s| s.cursor = to);
}
pub fn add_delta(delta: (f32, f32)) {
    with(|s| s.delta = delta);
}

// ── What `capture` calls, as the platform modules name it ──

pub fn prepare_relative_mouse_mode() -> bool {
    true
}
pub fn set_capture_window(_window: &Window) -> bool {
    true
}
pub fn begin_relative_mouse_mode() {
    with(|s| {
        s.relative = true;
        s.hidden = true;
        s.delta = (0.0, 0.0);
    });
}
pub fn end_relative_mouse_mode() {
    with(|s| {
        s.relative = false;
        s.hidden = false;
        s.calls.push(Call::End);
    });
}
pub fn uses_raw_mouse_input() -> bool {
    with(|s| s.raw)
}
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn uses_relative_deltas() -> bool {
    with(|s| s.raw)
}
pub fn get_cursor_position() -> Option<(i32, i32)> {
    with(|s| Some(s.cursor))
}
pub fn set_cursor_position(x: i32, y: i32) {
    with(|s| s.cursor = (x, y));
}
pub fn window_to_screen_position(_window: &Window, x: f32, y: f32) -> Option<(i32, i32)> {
    Some((x as i32, y as i32))
}
pub fn lock_cursor_to_point(_x: i32, _y: i32, _radius: i32) -> bool {
    with(|s| {
        s.locked = !s.lock_fails;
        s.locked
    })
}
pub fn lock_cursor_to_window(_window: &Window) -> bool {
    lock_cursor_to_point(0, 0, 0)
}
pub fn unlock_cursor() {
    with(|s| s.locked = false);
}
pub fn maintain_relative_mouse_mode(_x: i32, _y: i32, button_vk: i32) -> bool {
    with(|s| {
        s.maintained_vk = button_vk;
        !s.lost
    })
}
pub fn take_mouse_delta() -> (f32, f32) {
    with(|s| std::mem::take(&mut s.delta))
}
