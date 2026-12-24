//! Values as the store has them.

use serde::de::DeserializeOwned;
use serde::Serialize;

use super::KeepError;

/// A value longer than this is compressed.
const SHORT: usize = 512;

/// Largest value read back: a broken length must not take the machine's
/// memory.
const LARGEST: u32 = 1 << 30;

pub(super) fn hash_of(json: &[u8]) -> u128 {
    twox_hash::XxHash3_128::oneshot(json)
}

/// A value as JSON.
pub(super) trait Encode {
    fn json(&self) -> serde_json::Result<Vec<u8>>;
}

impl<T: Serialize> Encode for T {
    fn json(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(self)
    }
}

pub(super) fn damaged(key: &str, error: impl std::fmt::Display) -> KeepError {
    KeepError::Damaged(format!("{key}: {error}"))
}

/// `json` as the store has it: a byte that is 0, then the JSON; or 1, the
/// length of the JSON (u32 le), and the JSON compressed with zstd.
pub(crate) fn pack(json: Vec<u8>) -> Vec<u8> {
    let mut packed = vec![0];
    if json.len() > SHORT {
        let length = u32::try_from(json.len()).ok().filter(|n| *n <= LARGEST);
        // The fastest level: this is done for every player, every few seconds.
        if let (Some(length), Ok(small)) = (length, zstd::bulk::compress(&json, 1)) {
            packed[0] = 1;
            packed.extend(length.to_le_bytes());
            packed.extend(small);
            return packed;
        }
    }
    packed.extend(json);
    packed
}

pub(super) fn plain<'v>(
    key: &str,
    value: &'v [u8],
) -> Result<std::borrow::Cow<'v, [u8]>, KeepError> {
    match value.split_first() {
        Some((0, json)) => Ok(json.into()),
        Some((1, rest)) => {
            let (length, packed) = rest
                .split_first_chunk::<4>()
                .ok_or_else(|| damaged(key, "it is cut short"))?;
            let length = u32::from_le_bytes(*length);
            if length > LARGEST {
                return Err(damaged(key, "its length is wrong"));
            }
            zstd::bulk::decompress(packed, length as usize)
                .map(Into::into)
                .map_err(|error| damaged(key, error))
        }
        _ => Err(damaged(key, "it is written in no way this game knows")),
    }
}

pub(super) fn parse<T: DeserializeOwned>(key: &str, json: &[u8]) -> Result<T, KeepError> {
    serde_json::from_slice(json).map_err(|error| damaged(key, error))
}

pub(crate) fn unpack<T: DeserializeOwned>(key: &str, value: &[u8]) -> Result<T, KeepError> {
    parse(key, &plain(key, value)?)
}
