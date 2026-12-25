//! What players say to each other, between what knows microphones and ears and
//! what knows the network. Neither knows the other.
//!
//! [`Speaker`] on a player's character says who may hear them; the server's
//! word counts. What was said goes through the world: [`say`] on the machine
//! of who speaks, [`take_heard`] on those of who hears. What is in the packets
//! only the two ends know.

use std::collections::VecDeque;

use pulsar_scenedb::{Entity, World};

/// Packets that wait to be taken, at most: a second of a few voices. Nobody
/// takes them while a level loads, and nobody wants to hear them after.
const MAX_WAITING: usize = 512;

/// On the character of a player who may talk.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Speaker {
    /// Players this near hear them, in metres. 0: none do.
    pub reach: f32,
    /// Players whose characters are on the same channel hear them wherever
    /// they are. Empty: no channel.
    pub channel: String,
}

/// A packet of what another player said.
#[derive(Clone, Debug, PartialEq)]
pub struct Heard {
    /// The number the session gives them (`replication::PlayerId`).
    pub player: i64,
    /// Their character, if it is here.
    pub character: Option<Entity>,
    /// They are heard over a channel, wherever they are.
    pub by_channel: bool,
    pub packet: Vec<u8>,
}

/// On an entity of its own, while players on other machines can be talked to.
#[derive(Clone, Debug, Default)]
struct Talk {
    said: Vec<Vec<u8>>,
    heard: VecDeque<Heard>,
}

fn talk(world: &World) -> Option<Entity> {
    world.query::<&Talk>().next().map(|(at, _)| at)
}

/// Whether there is a network to other players: without one nobody listens.
pub fn is_connected(world: &World) -> bool {
    talk(world).is_some()
}

/// Send a packet to those who may hear the player here. `false`: nobody can.
pub fn say(world: &mut World, packet: Vec<u8>) -> bool {
    let at = talk(world);
    let Some(mut talk) = at.and_then(|at| world.get_mut::<Talk>(at)) else {
        return false;
    };
    let has_room = talk.said.len() < MAX_WAITING;
    if has_room {
        talk.said.push(packet);
    }
    has_room
}

/// What others said since the last call, in the order it came.
pub fn take_heard(world: &mut World) -> VecDeque<Heard> {
    let at = talk(world).filter(|at| {
        let talk = world.get::<Talk>(*at);
        talk.is_some_and(|talk| !talk.heard.is_empty())
    });
    let talk = at.and_then(|at| world.get_mut::<Talk>(at));
    talk.map(|mut talk| std::mem::take(&mut talk.heard))
        .unwrap_or_default()
}

/// The network's part, each step: bring what was `heard`, and take what the
/// player here said.
pub fn exchange(world: &mut World, heard: impl IntoIterator<Item = Heard>) -> Vec<Vec<u8>> {
    let at = talk(world).unwrap_or_else(|| {
        let at = world.spawn();
        world.insert(at, Talk::default());
        at
    });
    let mut heard = heard.into_iter().peekable();
    let is_idle = |talk: &Talk| talk.said.is_empty();
    if heard.peek().is_none() && world.get::<Talk>(at).is_none_or(is_idle) {
        return Vec::new();
    }
    let Some(mut talk) = world.get_mut::<Talk>(at) else {
        return Vec::new();
    };
    talk.heard.extend(heard);
    let late = talk.heard.len().saturating_sub(MAX_WAITING);
    talk.heard.drain(..late);
    std::mem::take(&mut talk.said)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_said_goes_out_once_and_what_is_heard_comes_in_order() {
        let mut world = World::new();
        assert!(!is_connected(&world));
        assert!(!say(&mut world, vec![1]), "nobody is there");
        assert!(exchange(&mut world, []).is_empty());
        assert!(is_connected(&world));
        assert!(say(&mut world, vec![1]) && say(&mut world, vec![2]));
        let heard = |byte| Heard {
            player: 3,
            character: None,
            by_channel: true,
            packet: vec![byte],
        };
        let said = exchange(&mut world, [heard(5), heard(6)]);
        assert_eq!(said, [vec![1], vec![2]]);
        assert!(exchange(&mut world, [heard(7)]).is_empty());
        assert_eq!(take_heard(&mut world), [heard(5), heard(6), heard(7)]);
        assert!(take_heard(&mut world).is_empty());
        // Nobody takes them: the newest are kept.
        exchange(&mut world, (0..MAX_WAITING + 9).map(|n| heard(n as u8)));
        let kept = take_heard(&mut world);
        assert_eq!((kept.len(), &kept[0]), (MAX_WAITING, &heard(9)));
    }
}
