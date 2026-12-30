//! What the store of a world in zones has of the other zones.

use super::packed::{damaged, unpack};
use super::{KeepError, Keeper};
use crate::zones::moves::{Kept, MovesCut};

/// What every key about other zones begins with.
const ZONE: &str = "zone/";

impl Keeper {
    /// What the store has of other zones; `None`: the world is not divided.
    pub(crate) fn take_zone(&mut self) -> Option<Kept> {
        self.zone.take()
    }

    pub(super) fn read_zone(&mut self) -> Result<Option<Kept>, KeepError> {
        let mut kept = Kept::default();
        let mut damaged = None;
        self.store.scan(ZONE, &mut |key, value| {
            if let Err(error) = read_of_zone(&mut kept, key, value) {
                damaged = Some(error);
            }
        })?;
        match damaged {
            Some(error) => Err(error),
            None => Ok((!kept.own.zone.is_empty()).then_some(kept)),
        }
    }

    pub(super) fn write_moves(&mut self, moves: MovesCut) -> Result<(), KeepError> {
        self.put(format!("{ZONE}own"), &moves.own)?;
        for (zone, known) in &moves.known {
            self.put(format!("{ZONE}known/{zone}"), known)?;
        }
        for ((zone, number), bytes) in moves.parcels {
            let key = parcel_key(&zone, number);
            self.pending.values.insert(key, Some(bytes.to_vec()));
        }
        for who in moves.went {
            // Not `put`: it is not one of the values that are compared.
            let began = moves.own.others_began.to_string().into_bytes();
            self.pending.values.insert(went_key(&who), Some(began));
        }
        for id in moves.ended {
            let key = format!("{ZONE}ended/{id}");
            self.pending.values.insert(key, Some(Vec::new()));
        }
        for id in moves.ended_went {
            let key = format!("{ZONE}ended/{id}");
            self.pending.values.insert(key, None);
        }
        for (zone, number) in moves.done {
            self.pending.values.insert(parcel_key(&zone, number), None);
        }
        Ok(())
    }
}

/// What `others_began` was when a player went on, from the value of their
/// [`went_key`]; 0: an older game wrote it, which did not say.
pub(super) fn went_when(value: &[u8]) -> u64 {
    let text = std::str::from_utf8(value).ok();
    text.and_then(|text| text.parse().ok()).unwrap_or(0)
}

pub(super) fn went_key(identity: &str) -> String {
    format!("{ZONE}went/{identity}")
}

pub(super) fn parcel_key(zone: &str, number: u64) -> String {
    format!("{ZONE}parcel/{zone}/{number:020}")
}

/// Put the value of `key`, which begins with [`ZONE`], into `kept`.
pub(super) fn read_of_zone(kept: &mut Kept, key: &str, value: Vec<u8>) -> Result<(), KeepError> {
    let (what, rest) = key[ZONE.len()..]
        .split_once('/')
        .unwrap_or((&key[ZONE.len()..], ""));
    match what {
        "own" => kept.own = unpack(key, &value)?,
        "known" => {
            kept.known.insert(rest.to_owned(), unpack(key, &value)?);
        }
        "ended" => {
            kept.ended.insert(rest.to_owned());
        }
        "parcel" => {
            let (zone, number) = rest.split_once('/').unwrap_or_default();
            let number = number.parse().map_err(|error| damaged(key, error))?;
            kept.parcels.insert((zone.to_owned(), number), value.into());
        }
        // A newer game's.
        _ => {}
    }
    Ok(())
}
