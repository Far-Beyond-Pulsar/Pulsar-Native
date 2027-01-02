//! Whether a person is in the middle of moving something in a viewport, or of
//! a brush stroke. An AI tool does not edit the level while they are
//! ([`crate::ai_tools::edit_scene`]); their own editing is not affected.
//!
//! Nothing is copied: a gizmo move is known in the viewport's renderer
//! ([`SelectionMove`]), a stroke that is still taking samples in its plugin's
//! [`Interaction`](crate::extend::Interaction), and any other drag by a tool
//! having taken the press and not yet had the release.
//!
//! A release can get lost (another program takes the focus, or the viewport is
//! hidden while the button is down). Nobody is holding the pointer on a
//! viewport that is hidden or whose window is not the active one, so nothing is
//! counted there, and a tool's press is forgotten. A plugin may keep its stroke
//! open after such a loss, so a stroke counts only on a viewport where a tool
//! has taken a press since it was last hidden or inactive.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use engine_backend::subsystems::render::SelectionMove;

use super::LevelEditorState;

/// One viewport's part. The viewport owns it; closing the viewport drops it,
/// and the editor's weak reference with it.
pub(crate) struct ViewportPointer {
    moving: SelectionMove,
    shown: AtomicBool,
    window_active: AtomicBool,
    /// A tool took the press that is still down.
    tool_held: AtomicBool,
    /// A tool has taken a press here since the viewport was last hidden or its
    /// window inactive. Kept after the release: a stroke is not over until its
    /// last samples have landed.
    tool_used: AtomicBool,
}

impl ViewportPointer {
    /// A viewport that is shown, in a window not yet known to be active.
    pub(crate) fn new(moving: SelectionMove) -> Arc<Self> {
        Arc::new(Self {
            moving,
            shown: AtomicBool::new(true),
            window_active: AtomicBool::new(false),
            tool_held: AtomicBool::new(false),
            tool_used: AtomicBool::new(false),
        })
    }

    pub(crate) fn set_shown(&self, shown: bool) {
        self.shown.store(shown, Ordering::Release);
        if !shown {
            self.forget_press();
        }
    }

    pub(crate) fn set_window_active(&self, active: bool) {
        self.window_active.store(active, Ordering::Release);
        if !active {
            self.forget_press();
        }
    }

    pub(crate) fn set_tool_held(&self, held: bool) {
        self.tool_held.store(held, Ordering::Release);
        if held {
            self.tool_used.store(true, Ordering::Release);
        }
    }

    /// The press may be answered by a release that never arrives.
    fn forget_press(&self) {
        self.tool_held.store(false, Ordering::Release);
        self.tool_used.store(false, Ordering::Release);
    }

    /// Whether a person can be holding the pointer here.
    fn in_front(&self) -> bool {
        self.shown.load(Ordering::Acquire) && self.window_active.load(Ordering::Acquire)
    }
}

/// What the editor looks at to know whether a person is moving something.
#[derive(Clone, Default)]
pub(crate) struct Pointers {
    viewports: Vec<Weak<ViewportPointer>>,
}

impl Pointers {
    pub(crate) fn add_viewport(&mut self, viewport: &Arc<ViewportPointer>) {
        self.viewports.retain(|open| open.strong_count() > 0);
        self.viewports.push(Arc::downgrade(viewport));
    }
}

/// What a person is in the middle of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PersonMoving {
    Gizmo,
    Stroke,
    Tool,
}

impl PersonMoving {
    /// For a refusal's message.
    pub(crate) fn describe(self) -> &'static str {
        match self {
            Self::Gizmo => "moving the selection with the gizmo or a controller",
            Self::Stroke => "making a brush stroke",
            Self::Tool => "using a tool in the viewport (a drag or a brush stroke)",
        }
    }
}

/// What a person is moving now, in any viewport of this editor.
pub(crate) fn person_moving(state: &LevelEditorState) -> Option<PersonMoving> {
    let mut tool_used = false;
    let mut tool_held = false;
    for viewport in state.pointers.viewports.iter().filter_map(Weak::upgrade) {
        if viewport.in_front() {
            if viewport.moving.in_progress() {
                return Some(PersonMoving::Gizmo);
            }
            tool_held |= viewport.tool_held.load(Ordering::Acquire);
            tool_used |= viewport.tool_used.load(Ordering::Acquire);
        }
    }
    if tool_used && crate::extend::interaction_in_progress(state) {
        return Some(PersonMoving::Stroke);
    }
    tool_held.then_some(PersonMoving::Tool)
}
