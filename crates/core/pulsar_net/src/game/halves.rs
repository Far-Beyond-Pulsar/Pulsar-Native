//! Datagrams through a browser's session, which may hold less than ours do.
//!
//! How much fits is up to the way and the browser, and 1,200 bytes with what
//! QUIC adds need not. Such a one goes in two halves, and is lost when either
//! is. The first byte says what follows: a whole one, or a half and which.

/// The low bits of the first byte; the others number the halves.
const WHOLE: u8 = 0;
const FIRST: u8 = 1;
const SECOND: u8 = 2;
const KIND: u8 = 0b11;
const NEXT: u8 = KIND + 1;
/// Halves kept that wait for the other. They are sent one after the other.
const WAITING: usize = 4;

/// Both directions of one session.
#[derive(Default)]
pub(super) struct Halves {
    /// The number of the last one cut, in the upper bits.
    number: u8,
    waiting: Vec<(u8, Vec<u8>)>,
}

impl Halves {
    /// Hand `datagram` to `send`, whole if `room` bytes with the first one are
    /// enough: the byte to begin with, and what follows it.
    pub fn send<E>(
        &mut self,
        datagram: &[u8],
        room: usize,
        mut send: impl FnMut(u8, &[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        if datagram.len() < room {
            return send(WHOLE, datagram);
        }
        self.number = self.number.wrapping_add(NEXT);
        let (first, second) = datagram.split_at(datagram.len() / 2);
        send(self.number | FIRST, first)?;
        send(self.number | SECOND, second)
    }

    /// What came. `None`: it is a half, and the other is not here.
    pub fn receive(&mut self, mut bytes: Vec<u8>) -> Option<Vec<u8>> {
        let head = *bytes.first()?;
        bytes.remove(0);
        let other = match head & KIND {
            WHOLE => return Some(bytes),
            FIRST | SECOND => head ^ (FIRST | SECOND),
            _ => return None,
        };
        let Some(at) = self.waiting.iter().position(|(half, _)| *half == other) else {
            if self.waiting.len() >= WAITING {
                self.waiting.remove(0);
            }
            self.waiting.push((head, bytes));
            return None;
        };
        let (_, other) = self.waiting.remove(at);
        Some(match head & KIND {
            FIRST => [bytes, other].concat(),
            _ => [other, bytes].concat(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(halves: &mut Halves, datagram: &[u8], room: usize) -> Vec<Vec<u8>> {
        let mut sent = Vec::new();
        let sends = halves.send(datagram, room, |head, rest| {
            sent.push([&[head], rest].concat());
            Ok::<_, ()>(())
        });
        assert_eq!(sends, Ok(()));
        sent
    }

    #[test]
    fn what_does_not_fit_goes_in_two() {
        let (mut here, mut there) = (Halves::default(), Halves::default());
        let datagram: Vec<u8> = (0..=250).collect();
        for room in [252, 251, 127] {
            let sent = sent(&mut here, &datagram, room);
            assert_eq!(sent.len(), if room == 252 { 1 } else { 2 });
            assert!(sent.iter().all(|part| part.len() <= room));
            let mut came: Vec<_> = sent.into_iter().map(|part| there.receive(part)).collect();
            assert_eq!(came.pop(), Some(Some(datagram.clone())));
            assert!(came.iter().all(Option::is_none), "only once it is whole");
        }
    }

    #[test]
    fn halves_of_different_ones_are_not_joined() {
        let (mut here, mut there) = (Halves::default(), Halves::default());
        // The second half of each is lost, of many more than are kept.
        for i in 0..200 {
            let mut parts = sent(&mut here, &[i; 100], 60);
            assert_eq!(there.receive(parts.remove(0)), None);
        }
        assert!(there.waiting.len() <= WAITING);
        // Late and the wrong way round.
        let (one, other) = (sent(&mut here, &[1; 99], 60), sent(&mut here, &[2; 99], 60));
        assert_eq!(there.receive(one[1].clone()), None);
        assert_eq!(there.receive(other[1].clone()), None);
        assert_eq!(there.receive(one[0].clone()), Some(vec![1; 99]));
        assert_eq!(there.receive(other[0].clone()), Some(vec![2; 99]));
        assert_eq!(there.receive(vec![]), None);
        assert_eq!(there.receive(vec![3, 1]), None);
    }
}
