//! What a cinematic (or gameplay) does to the picture of a world: a fade to a
//! colour and a dissolve from the view shown before.
//!
//! Whoever directs the view writes it ([`set_view_transition`]), each time a
//! weight changes, and writes the default when it gives the view back. The
//! renderers that draw the world read it every frame. It covers the world, not
//! what is drawn on the screen over it (HUD, subtitles).

use pulsar_scenedb::World;

/// The transition of a world's picture. The default changes nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewTransition {
    /// The colour faded to, linear RGB.
    pub fade_color: [f32; 3],
    /// The fade's weight: 0 none, 1 only the colour.
    pub fade: f32,
    /// The weight of the outgoing image over the live view: 1 as the dissolve
    /// starts, down to 0 when it is over.
    pub dissolve: f32,
    /// Names the outgoing image: give each dissolve a value of its own, and
    /// set it with `dissolve` above 0 in the same step that switches the view.
    /// The renderer then draws the view it showed last once more, holds that
    /// image, and mixes it over the new view from the next frame on.
    pub hold: u64,
}

/// The world's transition, on an entity of its own.
struct Current(ViewTransition);

/// Set what `world`'s picture does.
pub fn set_view_transition(world: &mut World, transition: ViewTransition) {
    let place = world.query::<&Current>().next().map(|(entity, _)| entity);
    let entity = match place {
        Some(entity) => entity,
        None if transition == ViewTransition::default() => return,
        None => world.spawn(),
    };
    world.insert(entity, Current(transition));
}

/// What `world`'s picture does.
pub fn view_transition(world: &World) -> ViewTransition {
    world
        .query::<&Current>()
        .next()
        .map_or_else(ViewTransition::default, |(_, current)| current.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_world_keeps_one_transition_and_makes_no_place_for_none() {
        let mut world = World::new();
        set_view_transition(&mut world, ViewTransition::default());
        assert_eq!(world.query::<&Current>().count(), 0);
        let half = ViewTransition {
            fade: 0.5,
            ..Default::default()
        };
        set_view_transition(&mut world, half);
        set_view_transition(&mut world, half);
        assert_eq!(world.query::<&Current>().count(), 1);
        assert_eq!(view_transition(&world), half);
        set_view_transition(&mut world, ViewTransition::default());
        assert_eq!(view_transition(&world), ViewTransition::default());
    }
}
