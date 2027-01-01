//! The squares of a level that are there to be shown, as a package has them.
//!
//! They are listed beside the level, in `<level>.squares`: small, since each
//! stand-in is an asset like any other.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use serde::{Deserialize, Serialize};

/// The squares of one level.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FarSquares {
    /// Of [`super::SquareSettings`]: a level that streams with others since has
    /// no use for these.
    pub side: f64,
    pub from: f64,
    pub squares: Vec<FarSquare>,
    /// The classes of what the stand-ins show: an object looks as it does in them
    /// for as long as its components of these do not change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub classes: Vec<String>,
    /// What each object that is under another is under, as far as something under
    /// it is in a stand-in.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parents: BTreeMap<String, String>,
}

/// One square that was made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FarSquare {
    /// The object whose space it is in; `None` for the level itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    pub size: i8,
    pub place: [i64; 3],
    /// Its stand-in, an asset whose origin is the corner of the square. `None`
    /// where nothing is left to be seen from so far.
    pub asset: Option<String>,
    /// The file that says which part of the stand-in is of which object, for
    /// [`super::bake::SquareCutterRegistration`]. `None`: none can be taken out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owners: Option<String>,
    /// The objects in it that are in no square below it, by their numbers there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<String>,
    /// The number that its first object has in the square above it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub first: u32,
    /// Whether it is still to be made ([`super::bake::MissingSquares`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_missing: bool,
}

fn is_zero(number: &u32) -> bool {
    *number == 0
}

impl FarSquares {
    /// Where the squares of the level in `level` are listed.
    pub fn path(level: &Path) -> PathBuf {
        let mut name = level.as_os_str().to_owned();
        name.push(".squares");
        PathBuf::from(name)
    }

    /// Those of the level in `level`; `None` when its package has none.
    pub fn open(level: &Path) -> Result<Option<Self>, String> {
        let path = Self::path(level);
        if !virtual_fs::is_file(&path) {
            return Ok(None);
        }
        let bytes = virtual_fs::read_file(&path).map_err(|e| format!("{e:#}"))?;
        let squares = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        Ok(Some(squares))
    }

    /// The files that have to be there with them.
    pub fn assets(&self) -> impl Iterator<Item = &str> {
        let squares = self.squares.iter();
        squares.flat_map(|it| it.asset.iter().chain(&it.owners).map(String::as_str))
    }

    /// [`Self::assets`], to name them anew.
    pub fn assets_mut(&mut self) -> impl Iterator<Item = &mut String> {
        let squares = self.squares.iter_mut();
        squares.flat_map(|it| it.asset.iter_mut().chain(&mut it.owners))
    }
}
