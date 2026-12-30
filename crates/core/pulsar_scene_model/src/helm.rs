//! What a player asks of something of theirs that is no character: the pedals
//! of a car, the sticks of a plane.
//!
//! The server decides how such a thing goes, and only its player knows what
//! they press. [`Helm`] on the object is where the two meet: on the player's
//! machine its plugin says what they ask ([`Helm::ask`]), the network brings it
//! to the server, and there the plugin takes it ([`Helm::take`]). Only what
//! the owner of the object asks arrives. What is in the bytes only the plugin
//! knows, and it trusts none of them: they come from another machine.
//!
//! An ask says all that is held at that moment, never what changed since the
//! last one: the newest is all that counts, and the others may get lost.
//!
//! A character has [`piloted`](crate::piloted) instead, which does not wait
//! for the server.

/// Most bytes one ask may take.
pub const MAX_ASK: usize = 48;

/// On an object that a player may steer. Its plugin puts it there on both
/// machines.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Helm {
    /// The player's machine: what they ask now.
    asks: Vec<u8>,
    /// The server: who asked last, and the number of it.
    from: Option<(i64, u32)>,
    heard: Option<Vec<u8>>,
}

impl Helm {
    /// The player here asks this from now on; nothing: they ask no more.
    /// `false`: it is too long, and they ask what they did.
    pub fn ask(&mut self, bytes: &[u8]) -> bool {
        let fits = bytes.len() <= MAX_ASK;
        if fits && self.asks != bytes {
            self.asks.clear();
            self.asks.extend_from_slice(bytes);
        }
        fits
    }

    /// Whether [`take`](Self::take) has something.
    pub fn has_news(&self) -> bool {
        self.heard.is_some()
    }

    /// What the player asked last, if they did since the last call (the
    /// server), and the number the session gives them.
    pub fn take(&mut self) -> Option<(i64, Vec<u8>)> {
        let heard = self.heard.take()?;
        self.from.map(|(player, _)| (player, heard))
    }

    // ---- the network ----

    /// What to send; nothing when it is empty.
    pub fn asks(&self) -> &[u8] {
        &self.asks
    }

    /// `player` asked this, and it is the `number`th they sent. Later ones may
    /// be here already.
    pub fn hear(&mut self, player: i64, number: u32, bytes: Vec<u8>) {
        let is_old = self
            .from
            .is_some_and(|(before, newest)| before == player && number <= newest);
        if is_old || bytes.len() > MAX_ASK {
            return;
        }
        self.from = Some((player, number));
        self.heard = Some(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_ask_counts() {
        let mut helm = Helm::default();
        assert_eq!(helm.take(), None);
        helm.hear(1, 2, vec![2]);
        helm.hear(1, 1, vec![1]);
        assert_eq!(helm.take(), Some((1, vec![2])));
        assert_eq!(helm.take(), None, "it was taken");
        helm.hear(1, 2, vec![2]);
        assert_eq!(helm.take(), None, "it came twice");
        // Another player counts from their own start.
        helm.hear(2, 1, vec![7]);
        assert_eq!(helm.take(), Some((2, vec![7])));
    }

    #[test]
    fn what_is_too_long_is_not_asked() {
        let mut helm = Helm::default();
        assert!(helm.ask(&[1; MAX_ASK]));
        assert!(!helm.ask(&[2; MAX_ASK + 1]));
        assert_eq!(helm.asks(), [1; MAX_ASK]);
        helm.hear(1, 1, vec![0; MAX_ASK + 1]);
        assert_eq!(helm.take(), None);
    }
}
