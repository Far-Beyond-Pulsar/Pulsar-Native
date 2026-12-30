//! Which object each local player's view follows, and the blend on the way
//! from one to the next.
//!
//! A **view target** is the entity a player looks through: when it (or an
//! object beneath it) carries an enabled `CameraComponent`, that camera is the
//! frame's camera ([`camera_selection::select_world_camera`](crate::camera_selection::select_world_camera)).
//! Possession sets it to the possessed pawn (`ScriptDriver::advance_possession`)
//! and clears it when the possession ends, unless gameplay looks elsewhere by
//! then; gameplay can retarget it at any time, for example to a cutscene camera
//! or back to the pawn: a Rust class with
//! [`Cx::set_view_target`](crate::class::Cx::set_view_target), a script with
//! `world::set_view_target` and `world::blend_view_target`, a host with
//! `ScriptDriver::set_view_target`.
//!
//! A change of target is a cut, or a [`ViewBlend`]: the view moves from the
//! camera shown to the new one over a time. Both cameras are live, so a blend
//! away from a running character or to a moving car follows both. A blend that
//! starts during another starts from the view as it is then, which goes on
//! blending underneath: the picture never jumps. A camera that is destroyed
//! while the view leaves it stays where it was last seen. Blends run on game
//! time: they stop with a paused game and slow with it.
//!
//! The state is a small shared handle owned by the [`TickLoop`](crate::tick::TickLoop)
//! (`view_targets()`), written and advanced on the tick thread and read by the
//! hosts' camera selection on theirs ([`ViewTargets::local_view`]). It is keyed
//! by player so a second local player is a later addition, not a rewrite; today
//! only [`LOCAL_PLAYER`] exists and the hosts read that one.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use pulsar_scenedb::{Entity, World};

use crate::camera_selection::{blended, left_camera, view_target_camera};
use crate::render_camera::RenderCamera;

/// A player's id: the one the session assigns when it starts them.
pub type PlayerId = i64;

/// The one local player a session starts today.
pub const LOCAL_PLAYER: PlayerId = 0;

/// Blends under way at once. One more makes the oldest stand still: what it
/// shows then is what the next one leaves from.
const MAX_BLENDS: usize = 4;

/// How the view moves along during a blend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BlendCurve {
    /// Starts and ends gently.
    #[default]
    EaseInOut,
    /// The same speed all the way.
    Linear,
    /// Starts gently.
    EaseIn,
    /// Ends gently.
    EaseOut,
}

impl BlendCurve {
    /// `Ease In Out`, `Linear`, `Ease In` or `Ease Out`, in any case and with or
    /// without the spaces; empty is the default. `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        let letters = text.chars().filter(|c| !c.is_whitespace());
        match letters.collect::<String>().to_ascii_lowercase().as_str() {
            "" | "easeinout" => Some(Self::EaseInOut),
            "linear" => Some(Self::Linear),
            "easein" => Some(Self::EaseIn),
            "easeout" => Some(Self::EaseOut),
            _ => None,
        }
    }

    /// How far the view has moved after the part `time` (0 to 1) of the blend.
    fn at(self, time: f32) -> f32 {
        match self {
            Self::EaseInOut => time * time * (3.0 - 2.0 * time),
            Self::Linear => time,
            Self::EaseIn => time * time,
            Self::EaseOut => time * (2.0 - time),
        }
    }
}

/// How the view gets to a new target.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewBlend {
    /// Seconds of game time; 0 (or less) is a cut.
    pub seconds: f32,
    pub curve: BlendCurve,
}

impl ViewBlend {
    /// At once.
    pub const CUT: Self = Self {
        seconds: 0.0,
        curve: BlendCurve::EaseInOut,
    };

    /// A blend of `seconds`, starting and ending gently.
    pub const fn over(seconds: f32) -> Self {
        Self {
            seconds,
            curve: BlendCurve::EaseInOut,
        }
    }

    pub const fn with_curve(self, curve: BlendCurve) -> Self {
        Self { curve, ..self }
    }

    fn is_cut(&self) -> bool {
        !(self.seconds.is_finite() && self.seconds > 0.0)
    }
}

/// A target, and its own camera as a tick saw it last: what a blend goes on
/// from when the object is gone.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Watched {
    pub(crate) target: Option<Entity>,
    pub(crate) seen: Option<RenderCamera>,
}

impl Watched {
    fn look(&mut self, world: &World) {
        let camera = self
            .target
            .and_then(|target| view_target_camera(world, target, None));
        if camera.is_some() {
            self.seen = camera;
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Running {
    from: Watched,
    blend: ViewBlend,
    elapsed: f32,
}

impl Running {
    fn is_over(&self) -> bool {
        self.elapsed >= self.blend.seconds
    }

    fn weight(&self) -> f32 {
        let time = (self.elapsed / self.blend.seconds).clamp(0.0, 1.0);
        self.blend.curve.at(time)
    }
}

/// What one player looks through at a moment: a target, and those the view is
/// still on its way from.
#[derive(Clone, Debug, Default)]
pub struct PlayerView {
    current: Watched,
    /// Oldest first. Each ends at the next one's `from`, the last at `current`.
    blends: Vec<Running>,
}

impl PlayerView {
    /// The entity the player looks through, or is on the way to.
    pub fn target(&self) -> Option<Entity> {
        self.current.target
    }

    /// Whether the view is on its way between cameras.
    pub fn is_blending(&self) -> bool {
        !self.blends.is_empty()
    }

    /// The targets the view leaves, oldest first, each with how far the view
    /// has moved to it from the ones before.
    pub(crate) fn outgoing(&self) -> impl Iterator<Item = (&Watched, f32)> {
        let weights = self.blends.iter().map(Running::weight);
        self.blends
            .iter()
            .map(|blend| &blend.from)
            .zip(std::iter::once(1.0).chain(weights))
    }

    /// How far the view has moved from [`Self::outgoing`] to the target.
    pub(crate) fn arrival(&self) -> f32 {
        self.blends.last().map_or(1.0, Running::weight)
    }

    fn follow(&mut self, world: &World, target: Option<Entity>, blend: ViewBlend) {
        if blend.is_cut() {
            self.blends.clear();
        } else if self.current.target == target {
            // There already, or on the way: asked every tick, it still arrives.
            return;
        } else {
            if self.blends.len() == MAX_BLENDS {
                self.hold_oldest(world);
            }
            self.blends.push(Running {
                from: self.current,
                blend,
                elapsed: 0.0,
            });
        }
        self.current = Watched { target, seen: None };
    }

    /// End the oldest blend where it is, without a jump: the next one leaves
    /// from the picture it showed.
    fn hold_oldest(&mut self, world: &World) {
        let oldest = self.blends.remove(0);
        let Some(next) = self.blends.first_mut() else {
            return;
        };
        let from = left_camera(world, &oldest.from);
        let to = left_camera(world, &next.from);
        if let (Some(from), Some(to)) = (from, to) {
            next.from = Watched {
                target: None,
                seen: Some(blended(from, to, oldest.weight())),
            };
        }
    }

    fn look(&mut self, world: &World) {
        for blend in &mut self.blends {
            blend.from.look(world);
        }
        self.current.look(world);
    }

    fn advance(&mut self, world: &World, seconds: f32) {
        for blend in &mut self.blends {
            blend.elapsed += seconds;
        }
        // One that arrived covers all before it.
        if let Some(arrived) = self.blends.iter().rposition(Running::is_over) {
            self.blends.drain(..=arrived);
        }
        self.look(world);
    }
}

impl From<Option<Entity>> for PlayerView {
    fn from(target: Option<Entity>) -> Self {
        Self {
            current: Watched { target, seen: None },
            blends: Vec::new(),
        }
    }
}

/// What each player's view follows. Clones share one map.
#[derive(Clone, Debug, Default)]
pub struct ViewTargets(Arc<Mutex<BTreeMap<PlayerId, PlayerView>>>);

impl ViewTargets {
    pub fn new() -> Self {
        Self::default()
    }

    fn map(&self) -> std::sync::MutexGuard<'_, BTreeMap<PlayerId, PlayerView>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The entity `player` looks through, if one is set. During a blend, the
    /// one the view is on the way to.
    pub fn get(&self, player: PlayerId) -> Option<Entity> {
        self.map().get(&player)?.target()
    }

    /// The local player's view target.
    pub fn local(&self) -> Option<Entity> {
        self.get(LOCAL_PLAYER)
    }

    /// What the local player looks through now, for the camera selection.
    pub fn local_view(&self) -> PlayerView {
        self.map().get(&LOCAL_PLAYER).cloned().unwrap_or_default()
    }

    /// Make `player`'s view follow `target`; `None`: no target, so the world's
    /// own camera selection shows the game. `false`, and nothing changes, for a
    /// target that is not alive.
    ///
    /// A blend to the target the view already has, or is on the way to, changes
    /// nothing. With no camera on either side of a blend (the host's free camera
    /// shows the game) there is nothing to blend, and the view cuts.
    pub fn follow(
        &self,
        world: &World,
        player: PlayerId,
        target: Option<Entity>,
        blend: ViewBlend,
    ) -> bool {
        if target.is_some_and(|target| !world.is_alive(target)) {
            tracing::warn!("The view target is not a live entity; the view is unchanged");
            return false;
        }
        let mut map = self.map();
        let view = map.entry(player).or_default();
        // Where the view leaves from, should it be destroyed before the next tick.
        view.look(world);
        view.follow(world, target, blend);
        true
    }

    /// `seconds` of game time passed.
    pub(crate) fn advance(&self, world: &World, seconds: f32) {
        for view in self.map().values_mut() {
            view.advance(world, seconds);
        }
    }

    /// A cut to `target`.
    pub(crate) fn set(&self, player: PlayerId, target: Entity) {
        self.map().insert(player, Some(target).into());
    }

    pub(crate) fn clear(&self, player: PlayerId) {
        self.map().remove(&player);
    }

    /// Nobody has a target: the session ended.
    pub(crate) fn clear_all(&self) {
        self.map().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_share_the_map_and_players_are_separate() {
        let targets = ViewTargets::new();
        let seen_elsewhere = targets.clone();
        let (a, b) = (Entity::from_bits(1), Entity::from_bits(2));
        assert_eq!(seen_elsewhere.local(), None);
        targets.set(LOCAL_PLAYER, a);
        targets.set(1, b);
        assert_eq!(seen_elsewhere.local(), Some(a));
        assert_eq!(seen_elsewhere.get(1), Some(b));
        targets.clear(LOCAL_PLAYER);
        assert_eq!(seen_elsewhere.local(), None);
        assert_eq!(seen_elsewhere.get(1), Some(b));
        targets.clear_all();
        assert_eq!(seen_elsewhere.get(1), None);
    }

    #[test]
    fn curves_start_at_0_end_at_1_and_never_turn_back() {
        for name in pulsar_world_registry::view_blend::BlendCurveName::CHOICES {
            let curve = BlendCurve::parse(name).expect("a choice of the pin is a curve");
            assert_eq!((curve.at(0.0), curve.at(1.0)), (0.0, 1.0), "{name}");
            let steps: Vec<f32> = (0..=20).map(|n| curve.at(n as f32 / 20.0)).collect();
            assert!(steps.windows(2).all(|w| w[0] < w[1]), "{name}: {steps:?}");
        }
        assert_eq!(BlendCurve::parse(""), Some(BlendCurve::EaseInOut));
        assert_eq!(BlendCurve::parse("easeOUT"), Some(BlendCurve::EaseOut));
        assert_eq!(BlendCurve::parse("bouncy"), None);
    }

    #[test]
    fn a_blend_of_no_length_is_a_cut() {
        assert!(ViewBlend::CUT.is_cut() && ViewBlend::default().is_cut());
        for seconds in [-1.0, f32::NAN, f32::INFINITY] {
            assert!(ViewBlend::over(seconds).is_cut(), "{seconds}");
        }
        assert!(!ViewBlend::over(0.1).is_cut());
    }
}
