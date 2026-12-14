//! What recorded scopes mean: what each is doing, which waits are idle and
//! which are contention. This is the one place the viewer guesses from names;
//! a producer's declaration ([`profiling::Declaration`]) always wins, and
//! what was guessed says so.
//!
//! Nothing here is specific to one producer: a headset thread, a game and the
//! editor are read the same way.

use profiling_store::{Recording, ScopeCategory, StrId};

use super::layout::Domain;
use crate::profile_db::is_wait_name;

/// What a span is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanKind {
    Cpu,
    Gpu,
    Rendering,
    Runtime,
    Interface,
    LockWait,
    IdleWait,
}

impl SpanKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU work",
            Self::Gpu => "GPU",
            Self::Rendering => "Rendering",
            Self::Runtime => "Runtime / external",
            Self::Interface => "UI and tools",
            Self::LockWait => "Lock wait",
            Self::IdleWait => "Idle wait",
        }
    }

    pub fn is_wait(self) -> bool {
        matches!(self, Self::LockWait | Self::IdleWait)
    }
}

/// A span's kind, and whether it was guessed from its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meaning {
    pub kind: SpanKind,
    pub inferred: bool,
}

fn declared(category: ScopeCategory) -> SpanKind {
    match category {
        ScopeCategory::Work => SpanKind::Cpu,
        ScopeCategory::IdleWait => SpanKind::IdleWait,
        ScopeCategory::LockWait => SpanKind::LockWait,
        ScopeCategory::Runtime => SpanKind::Runtime,
        ScopeCategory::Rendering => SpanKind::Rendering,
        ScopeCategory::Interface => SpanKind::Interface,
    }
}

/// What the scope named `name` is doing on a lane of `domain`.
pub fn meaning(recording: &Recording, name: StrId, domain: Domain) -> Meaning {
    match recording.scope_categories.get(&name) {
        Some(&category) => Meaning {
            kind: declared(category),
            inferred: false,
        },
        None if domain == Domain::Gpu && !is_wait_name(recording.string(name)) => Meaning {
            // The lane says it ran on the GPU.
            kind: SpanKind::Gpu,
            inferred: false,
        },
        None => Meaning {
            kind: guess(recording.string(name)),
            inferred: true,
        },
    }
}

/// Whether time in this scope is waiting.
pub fn is_wait(recording: &Recording, name: StrId) -> bool {
    match recording.scope_categories.get(&name) {
        Some(&category) => declared(category).is_wait(),
        None => is_wait_name(recording.string(name)),
    }
}

/// Waits paced from outside, rather than contention.
const IDLE: &[&str] = &[
    "idle",
    "sleep",
    "park",
    "xrwaitframe",
    "vsync",
    "wait for headset",
];
const RENDER: &[&str] = &[
    "draw",
    "render",
    "record",
    "pass",
    "passes",
    "shadow",
    "gbuffer",
    "gi",
    "post",
    "postprocess",
    "graph",
    "helio",
    "gather",
    "mirror",
    "cull",
    "culling",
];
const INTERFACE: &[&str] = &["ui", "layout", "paint", "text", "widget", "editor"];

fn words(name: &str) -> impl Iterator<Item = String> + '_ {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
}

/// A kind guessed from a name.
pub fn guess(name: &str) -> SpanKind {
    let lower = name.to_ascii_lowercase();
    if is_wait_name(name) {
        return if IDLE.iter().any(|w| lower.contains(w)) {
            SpanKind::IdleWait
        } else {
            SpanKind::LockWait
        };
    }
    // OpenXR calls (`xrBeginFrame`, also inside a prefix) and compositors.
    if words(name).any(|w| w.starts_with("xr"))
        || lower.contains("openxr")
        || lower.contains("compositor")
    {
        return SpanKind::Runtime;
    }
    for word in words(name) {
        // Short words only match whole ("gi" is not part of "guid", nor
        // "text" of "texture"); longer ones also as a beginning ("renderer").
        let matches = |list: &[&str]| {
            list.iter()
                .any(|r| word == *r || (r.len() > 4 && word.starts_with(r)))
        };
        if matches(RENDER) {
            return SpanKind::Rendering;
        }
        if matches(INTERFACE) {
            return SpanKind::Interface;
        }
    }
    SpanKind::Cpu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_guessed_by_what_they_say() {
        for (name, kind) in [
            ("wait: submit gate", SpanKind::LockWait),
            ("xrWaitFrame", SpanKind::IdleWait),
            ("VR::wait for headset (xrWaitFrame)", SpanKind::IdleWait),
            ("VR::wait for GPU locks", SpanKind::LockWait),
            ("VR::xrBeginFrame", SpanKind::Runtime),
            ("VR::xrEndFrame", SpanKind::Runtime),
            ("VR::locate eyes (xrLocateViews)", SpanKind::Runtime),
            ("VR::record left eye", SpanKind::Rendering),
            ("VR::mirror", SpanKind::Rendering),
            ("UI frame", SpanKind::Interface),
            ("GI reflections", SpanKind::Rendering),
            ("cook texture", SpanKind::Cpu),
            ("record passes", SpanKind::Rendering),
            ("text shaping", SpanKind::Interface),
            ("build_guid_table", SpanKind::Cpu),
        ] {
            assert_eq!(guess(name), kind, "{name}");
        }
    }
}
