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
//! The newest ask is all that counts, and the others may get lost: one says
//! all that is held at that moment, or repeats what may not have arrived.
//!
//! The player need not wait for the server. A plugin that moves the thing at
//! once on their machine says so ([`Helm::go_ahead`]), and the network leaves
//! it where it is there. The plugin on the server says how the thing really
//! went ([`Helm::answer`]), the network brings that to the player, and the
//! plugin there puts right what it had wrong ([`Helm::take_answer`]).
//!
//! A character has [`piloted`](crate::piloted) instead.

/// Most bytes one ask may take.
pub const MAX_ASK: usize = 200;
/// Most bytes one answer may take.
pub const MAX_ANSWER: usize = 128;

/// On an object that a player may steer. Its plugin puts it there on both
/// machines.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Helm {
    /// The player's machine: what they ask now.
    asks: Vec<u8>,
    /// The server: who asked last, and the number of it.
    from: Option<(i64, u32)>,
    heard: Option<Vec<u8>>,
    /// The player's machine: its plugin moves the object here.
    ahead: bool,
    /// The server: what it says of the object now.
    answer: Vec<u8>,
    /// The player's machine: what the server said since it was last looked at.
    answered: Option<Vec<u8>>,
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

    /// Whether this machine moves the object at once as the player here asks:
    /// then the network does not put it where the server has it.
    pub fn go_ahead(&mut self, ahead: bool) {
        self.ahead = ahead;
    }

    /// The server tells the owner of the object this of it from now on;
    /// nothing: no more. `false`: it is too long, and it tells what it did.
    pub fn answer(&mut self, bytes: &[u8]) -> bool {
        let fits = bytes.len() <= MAX_ANSWER;
        if fits && self.answer != bytes {
            self.answer.clear();
            self.answer.extend_from_slice(bytes);
        }
        fits
    }

    /// Whether [`take_answer`](Self::take_answer) has something.
    pub fn is_answered(&self) -> bool {
        self.answered.is_some()
    }

    /// What the server said last, if it did since the last call. An older one
    /// may come after a newer one: the bytes have to tell.
    pub fn take_answer(&mut self) -> Option<Vec<u8>> {
        self.answered.take()
    }

    // ---- the network ----

    /// What to send; nothing when it is empty.
    pub fn asks(&self) -> &[u8] {
        &self.asks
    }

    /// Whether the plugin here moves the object ([`Self::go_ahead`]).
    pub fn is_ahead(&self) -> bool {
        self.ahead
    }

    /// What to tell the owner; nothing when it is empty.
    pub fn answers(&self) -> &[u8] {
        &self.answer
    }

    /// The server says this of the object.
    pub fn hear_answer(&mut self, bytes: Vec<u8>) {
        if bytes.len() <= MAX_ANSWER {
            self.answered = Some(bytes);
        }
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

    #[test]
    fn an_answer_is_told_until_it_is_another() {
        let mut there = Helm::default();
        assert!(there.answer(&[1; MAX_ANSWER]));
        assert!(!there.answer(&[2; MAX_ANSWER + 1]));
        let mut here = Helm::default();
        here.hear_answer(there.answers().to_vec());
        assert!(here.is_answered());
        assert_eq!(here.take_answer(), Some(vec![1; MAX_ANSWER]));
        assert_eq!(here.take_answer(), None, "it was taken");
        here.hear_answer(vec![0; MAX_ANSWER + 1]);
        assert!(!here.is_answered());
    }
}
