//! Capturing the pointer while a viewport's camera is held (right button look and fly, middle button or
//! Shift + right button pan): the cursor is hidden and locked at the press point, motion arrives as raw relative
//! deltas so a drag never stops at the window's edge, and the cursor goes back where it was on release.
//!
//! Written once over [`crate::cursor`]. The level editor's viewport, which keeps its capture state in atomics shared
//! with its input thread, takes and returns the pointer with [`lock`] and [`release`]. A view creates a [`PointerCapture`] on the press, calls [`PointerCapture::poll`] often
//! while it lives (a timer, a thread) and drops it (or calls [`PointerCapture::end`]) on release, focus loss,
//! Escape or when its tab is hidden. Dropping always releases the cursor.

// Tests run the capture against a recorded pointer: the real one would move the developer's cursor.
#[cfg(not(test))]
use crate::cursor;
#[cfg(test)]
use fake_cursor as cursor;
#[cfg(test)]
mod fake_cursor;
use gpui::{Pixels, Point, Window};

/// The button that started the capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Right,
    Middle,
}

impl Button {
    /// The Windows virtual-key code the capture is tied to (a released button ends it, even if no mouse-up arrived).
    pub fn virtual_key(self) -> i32 {
        match self {
            Button::Middle => 0x04,
            Button::Right => 0x02,
        }
    }
}

/// Whether letting `released` go ends a capture that `held` started: the other camera button does
/// not end it (nor start a second one, which the views refuse).
pub fn released_ends(held: Option<Button>, released: Button) -> bool {
    held == Some(released)
}

/// Why [`lock`] did not take the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockError {
    /// Relative mouse mode could not be prepared; what had been set up is undone.
    Prepare,
    /// The pointer could not be locked. `anchor` is the press's screen position, where one was found.
    Lock {
        reason: &'static str,
        anchor: Option<(i32, i32)>,
    },
}

/// The first half of a capture: locks the cursor at the window position `position` (a mouse-down) and returns the
/// screen point it was locked at (none where the platform has no global position). The caller then starts relative
/// motion ([`cursor::begin_relative_mouse_mode`]) and ends the capture with [`release`]. For a view that keeps the
/// capture's state itself; otherwise use [`PointerCapture`].
pub fn lock(window: &mut Window, position: Point<Pixels>) -> Result<Option<(i32, i32)>, LockError> {
    if !cursor::prepare_relative_mouse_mode() {
        cursor::end_relative_mouse_mode();
        cursor::unlock_cursor();
        return Err(LockError::Prepare);
    }
    #[cfg(target_os = "windows")]
    if !cursor::set_capture_window(window) {
        return Err(LockError::Lock {
            reason: "Could not associate mouse capture with the editor window",
            anchor: None,
        });
    }
    let (window_x, window_y): (f32, f32) = (position.x.into(), position.y.into());
    // The OS pointer location directly: converting window coordinates to screen coordinates can introduce a
    // DPI-scaled offset, visible when the capture ends and the pointer is put back.
    let anchor = cursor::get_cursor_position()
        .or_else(|| cursor::window_to_screen_position(window, window_x, window_y));
    match anchor {
        Some((screen_x, screen_y)) => {
            #[cfg(target_os = "windows")]
            {
                let locked = if cursor::uses_raw_mouse_input() {
                    cursor::lock_cursor_to_point(screen_x, screen_y, 0)
                } else {
                    cursor::lock_cursor_to_window(window)
                };
                if !locked {
                    cursor::unlock_cursor();
                    return Err(LockError::Lock {
                        reason: "Cursor lock failed; camera capture was not started",
                        anchor,
                    });
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = (screen_x, screen_y);
                cursor::lock_cursor_to_window(window);
            }
        }
        None => {
            #[cfg(target_os = "windows")]
            {
                if cursor::uses_raw_mouse_input() {
                    cursor::unlock_cursor();
                    return Err(LockError::Lock {
                        reason: "No native cursor position; camera capture was not started",
                        anchor,
                    });
                }
                if !cursor::lock_cursor_to_window(window) {
                    cursor::unlock_cursor();
                    return Err(LockError::Lock {
                        reason: "Cursor lock failed; camera capture was not started",
                        anchor,
                    });
                }
            }
            // There is no global pointer position (for example, on Wayland). The platform backend still applies
            // its window or compositor lock.
            #[cfg(not(target_os = "windows"))]
            cursor::lock_cursor_to_window(window);
        }
    }
    Ok(anchor)
}

/// Ends a capture: relative mode off, the cursor unlocked, shown and put back at `anchor`.
pub fn release(anchor: Option<(i32, i32)>) {
    cursor::end_relative_mouse_mode();
    cursor::unlock_cursor();
    if let Some((x, y)) = anchor {
        cursor::set_cursor_position(x, y);
    }
}

/// What one [`PointerCapture::poll`] found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Polled {
    /// Pixels the pointer moved since the last poll (raw, device-relative where the platform has it).
    Delta(f32, f32),
    /// The capture lost the pointer (focus, or the initiating button went up): it has ended already.
    Lost,
}

/// A held pointer capture. Ends when dropped.
pub struct PointerCapture {
    button: Button,
    /// The screen point the cursor was locked at and returns to (none where the platform has no global position).
    anchor: Option<(i32, i32)>,
    /// The first poll discards what piled up before the capture (non-Windows: stale motion).
    first: bool,
    ended: bool,
}

impl PointerCapture {
    /// Starts a capture at the window position `position` (a mouse-down). `None` when the platform could not give
    /// the pointer over (raw input or the lock failed): the caller then follows ordinary mouse-move events.
    pub fn begin(window: &mut Window, position: Point<Pixels>, button: Button) -> Option<Self> {
        let anchor = lock(window, position).ok()?;
        cursor::begin_relative_mouse_mode();
        Some(Self {
            button,
            anchor,
            first: true,
            ended: false,
        })
    }

    pub fn button(&self) -> Button {
        self.button
    }

    /// The motion since the last poll, or [`Polled::Lost`] once the capture no longer owns the pointer.
    pub fn poll(&mut self) -> Polled {
        if self.ended {
            return Polled::Lost;
        }
        let first = std::mem::replace(&mut self.first, false);
        #[cfg(target_os = "windows")]
        {
            let Some((ax, ay)) = self.anchor else {
                self.end();
                return Polled::Lost;
            };
            if !cursor::maintain_relative_mouse_mode(ax, ay, self.button.virtual_key()) {
                tracing::debug!("pointer capture: ended after focus or button loss");
                self.end();
                return Polled::Lost;
            }
            let (dx, dy) = if cursor::uses_raw_mouse_input() {
                cursor::take_mouse_delta()
            } else {
                // Raw input could not register: the cursor's offset from the lock point, then warp it back.
                let (x, y) = cursor::get_cursor_position().unwrap_or((ax, ay));
                let (dx, dy) = ((x - ax) as f32, (y - ay) as f32);
                if dx != 0.0 || dy != 0.0 {
                    cursor::set_cursor_position(ax, ay);
                }
                if first {
                    (0.0, 0.0)
                } else {
                    (dx, dy)
                }
            };
            Polled::Delta(dx, dy)
        }
        #[cfg(target_os = "macos")]
        {
            let (dx, dy) = cursor::take_mouse_delta();
            if first {
                Polled::Delta(0.0, 0.0)
            } else {
                Polled::Delta(dx, dy)
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            if cursor::uses_relative_deltas() {
                let (dx, dy) = cursor::take_mouse_delta();
                return if first {
                    Polled::Delta(0.0, 0.0)
                } else {
                    Polled::Delta(dx, dy)
                };
            }
            // X11: the pointer's offset from the lock point, then warp it back.
            if let (Some((ax, ay)), Some((x, y))) = (self.anchor, cursor::get_cursor_position()) {
                let (dx, dy) = ((x - ax) as f32, (y - ay) as f32);
                if dx != 0.0 || dy != 0.0 {
                    cursor::set_cursor_position(ax, ay);
                    return if first {
                        Polled::Delta(0.0, 0.0)
                    } else {
                        Polled::Delta(dx, dy)
                    };
                }
            }
            Polled::Delta(0.0, 0.0)
        }
    }

    /// Ends the capture: relative mode off, the cursor unlocked, shown and put back at the press point.
    pub fn end(&mut self) {
        if std::mem::replace(&mut self.ended, true) {
            return;
        }
        release(self.anchor);
    }

    pub fn ended(&self) -> bool {
        self.ended
    }
}

impl Drop for PointerCapture {
    fn drop(&mut self) {
        self.end();
    }
}

/// Why a capture ends besides the button going up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interrupt {
    /// The window or the view lost focus.
    FocusLost,
    /// Escape was pressed.
    Escape,
    /// The view's tab went behind another or the view was hidden.
    Hidden,
    /// The button went up.
    Released,
}

/// Whether `interrupt` ends a capture that is `active`.
pub fn ends(active: bool, interrupt: Interrupt) -> bool {
    active
        && matches!(
            interrupt,
            Interrupt::FocusLost | Interrupt::Escape | Interrupt::Hidden | Interrupt::Released
        )
}

#[cfg(test)]
mod tests {
    use super::fake_cursor as fake;
    #[cfg(target_os = "windows")]
    use super::fake_cursor::Call;
    use super::*;
    use gpui::{point, px, TestAppContext, VisualTestContext};

    /// The pointer before a press: at `(300, 200)` on screen, everything working.
    fn window(cx: &mut TestAppContext) -> &mut VisualTestContext {
        fake::reset();
        cx.add_empty_window()
    }

    fn press(cx: &mut VisualTestContext, button: Button) -> Option<PointerCapture> {
        cx.update(|window, _| PointerCapture::begin(window, point(px(10.0), px(20.0)), button))
    }

    /// Cursor free and shown, and back where it was pressed.
    fn assert_given_back() {
        let state = fake::state();
        assert!(
            !state.locked && !state.hidden && !state.relative,
            "{state:?}"
        );
        assert_eq!(state.cursor, (300, 200), "{state:?}");
    }

    #[gpui::test]
    fn a_press_locks_and_hides_the_cursor_and_dropping_gives_it_back(cx: &mut TestAppContext) {
        let cx = window(cx);
        for button in [Button::Right, Button::Middle] {
            fake::reset();
            let mut capture = press(cx, button).expect("captured");
            let state = fake::state();
            assert!(state.locked && state.hidden && state.relative, "{state:?}");
            assert_eq!(capture.button(), button);
            // The pointer drifts while held; the release puts it back.
            fake::move_cursor((900, 40));
            fake::add_delta((5.0, -3.0));
            let first = capture.poll();
            #[cfg(target_os = "windows")]
            {
                assert_eq!(first, Polled::Delta(5.0, -3.0));
                assert_eq!(fake::state().maintained_vk, button.virtual_key());
            }
            let _ = first;
            drop(capture);
            assert_given_back();
        }
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn losing_focus_or_the_button_ends_the_capture_once_and_gives_the_cursor_back(
        cx: &mut TestAppContext,
    ) {
        let cx = window(cx);
        let mut capture = press(cx, Button::Right).expect("captured");
        fake::lose_capture();
        assert_eq!(capture.poll(), Polled::Lost);
        assert!(capture.ended());
        assert_given_back();
        // Polling on and dropping do not release or warp again.
        fake::move_cursor((5, 5));
        assert_eq!(capture.poll(), Polled::Lost);
        capture.end();
        drop(capture);
        assert_eq!(fake::state().cursor, (5, 5));
        assert_eq!(fake::calls(Call::End), 1);
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn without_raw_input_the_offset_from_the_press_is_the_motion(cx: &mut TestAppContext) {
        let cx = window(cx);
        fake::set_raw(false);
        let mut capture = press(cx, Button::Middle).expect("captured");
        // The first poll discards what moved before the capture.
        fake::move_cursor((310, 190));
        assert_eq!(capture.poll(), Polled::Delta(0.0, 0.0));
        fake::move_cursor((307, 204));
        assert_eq!(capture.poll(), Polled::Delta(7.0, 4.0));
        assert_eq!(fake::state().cursor, (300, 200), "warped back");
        capture.end();
        assert_given_back();
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn a_lock_that_fails_leaves_the_cursor_free(cx: &mut TestAppContext) {
        let cx = window(cx);
        fake::fail_lock();
        assert!(press(cx, Button::Right).is_none());
        assert_given_back();
    }

    /// X11: the pointer is queried, and warped back to where it was pressed.
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    #[gpui::test]
    fn on_x11_the_offset_from_the_press_is_the_motion(cx: &mut TestAppContext) {
        let cx = window(cx);
        fake::set_raw(false);
        let mut capture = press(cx, Button::Right).expect("captured");
        // The first poll discards what moved before the capture.
        fake::move_cursor((310, 190));
        assert_eq!(capture.poll(), Polled::Delta(0.0, 0.0));
        assert_eq!(fake::state().cursor, (300, 200), "warped back");
        fake::move_cursor((307, 204));
        assert_eq!(capture.poll(), Polled::Delta(7.0, 4.0));
        assert_eq!(fake::state().cursor, (300, 200), "warped back");
        assert_eq!(capture.poll(), Polled::Delta(0.0, 0.0));
    }

    /// Wayland: motion arrives as deltas, and the pointer cannot be warped.
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    #[gpui::test]
    fn on_wayland_the_deltas_are_the_motion(cx: &mut TestAppContext) {
        let cx = window(cx);
        let mut capture = press(cx, Button::Right).expect("captured");
        // The first poll discards what piled up before the capture.
        fake::add_delta((40.0, 40.0));
        assert_eq!(capture.poll(), Polled::Delta(0.0, 0.0));
        fake::add_delta((5.0, -3.0));
        fake::move_cursor((900, 40));
        assert_eq!(capture.poll(), Polled::Delta(5.0, -3.0));
        assert_eq!(fake::state().cursor, (900, 40), "not warped");
        assert_eq!(capture.poll(), Polled::Delta(0.0, 0.0));
    }

    #[gpui::test]
    fn an_ended_capture_releases_once(cx: &mut TestAppContext) {
        let cx = window(cx);
        let mut capture = press(cx, Button::Right).expect("captured");
        capture.end();
        assert!(capture.ended());
        assert_given_back();
        // The pointer is the user's again: nothing below may move it.
        fake::move_cursor((5, 5));
        assert_eq!(capture.poll(), Polled::Lost);
        capture.end();
        drop(capture);
        assert_eq!(fake::state().cursor, (5, 5));
        assert_eq!(fake::calls(fake::Call::End), 1);
    }

    #[test]
    fn only_the_button_that_started_a_capture_ends_it() {
        assert!(released_ends(Some(Button::Right), Button::Right));
        assert!(released_ends(Some(Button::Middle), Button::Middle));
        assert!(!released_ends(Some(Button::Right), Button::Middle));
        assert!(!released_ends(Some(Button::Middle), Button::Right));
        assert!(!released_ends(None, Button::Right));
    }

    #[test]
    fn the_buttons_name_their_windows_virtual_keys() {
        assert_eq!(Button::Right.virtual_key(), 0x02);
        assert_eq!(Button::Middle.virtual_key(), 0x04);
    }

    #[test]
    fn every_interrupt_ends_an_active_capture_and_none_ends_an_idle_one() {
        for i in [
            Interrupt::FocusLost,
            Interrupt::Escape,
            Interrupt::Hidden,
            Interrupt::Released,
        ] {
            assert!(ends(true, i), "{i:?}");
            assert!(!ends(false, i), "{i:?}");
        }
    }
}
