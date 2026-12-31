//! The squares of a level that are there to be shown, as a package has them.
//!
//! They are listed beside the level, in `<level>.squares`: small, since each
//! stand-in is an asset like any other.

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

    /// The assets that have to be there with them.
    pub fn assets(&self) -> impl Iterator<Item = &str> {
        self.squares.iter().filter_map(|it| it.asset.as_deref())
    }
}
