//! Capturing the pointer while a viewport's camera is held (right button look and fly, middle button or
//! Shift + right button pan): the cursor is hidden and locked at the press point, motion arrives as raw relative
//! deltas so a drag never stops at the window's edge, and the cursor goes back where it was on release.
//!
//! Written once over [`crate::cursor`]. The level editor's viewport, which keeps its capture state in atomics shared
//! with its input thread, takes and returns the pointer with [`lock`] and [`release`]. A view creates a [`PointerCapture`] on the press, calls [`PointerCapture::poll`] often
//! while it lives (a timer, a thread) and drops it (or calls [`PointerCapture::end`]) on release, focus loss,
//! Escape or when its tab is hidden. Dropping always releases the cursor.

use crate::cursor;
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
    use super::*;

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
