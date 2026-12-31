//! How large the cells of a level are, and from how far they come in.
//!
//! A level gives both as numbers, or leaves them to the engine with the text
//! `auto`. The engine then looks at the level's objects and nothing else, so
//! the same file gives the same sizes on every machine.
//!
//! What was picked is kept in the level ([`StreamingSettings::PICKED_KEY`]), by
//! the editor. A level near the limit would else get other cells, all of them
//! made again, for one lamp more. The kept size changes only once the count is
//! clearly past the limit ([`limit`]).
//!
//! Most of the land decides, so a very dense town in a wide country may load
//! nearly whole: such a level is given numbers.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde_json::{json, Value};

use super::range::Wanted;
use super::{own_reaches, Box3, Tree};
use crate::scene::runtime_level::PreparedLevelFile;

/// How a level streams: its `world_settings`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamingSettings {
    /// Side of the smallest cell, in metres.
    pub cell_size: f64,
    /// How near a source brings a smallest cell in, in metres.
    pub load_range: f64,
}

impl StreamingSettings {
    pub const ENABLED_KEY: &'static str = "level_streaming";
    /// The level is split into regions, and one file per object (`level_files`).
    pub const SPLIT_KEY: &'static str = "split_into_regions";
    pub const CELL_SIZE_KEY: &'static str = "streaming_cell_size";
    pub const LOAD_RANGE_KEY: &'static str = "streaming_load_range";
    /// What [`Self::CELL_SIZE_KEY`] and [`Self::LOAD_RANGE_KEY`] hold in place
    /// of a number when the engine picks it from the level's content.
    pub const AUTO: &'static str = "auto";
    /// The cell size the engine picked for a level that leaves both to it, in
    /// metres. No one sets it by hand.
    pub const PICKED_KEY: &'static str = "streaming_picked_cell_size";
    /// What a level that streams and has no value for a size gets. It is not
    /// automatic, so that a level saved without sizes keeps how it plays.
    pub const DEFAULT: Self = Self::of_cell(64.0);

    /// Cells of this size, in metres, with the range that goes with it.
    const fn of_cell(cell_size: f64) -> Self {
        Self {
            cell_size,
            load_range: cell_size * RANGE_IN_CELLS,
        }
    }

    /// The sizes a level has that leaves one or both to the engine, as far as
    /// its `world_settings` say. `None` while nothing was picked for it yet, for
    /// one that does not stream, and for one with numbers of its own.
    pub fn picked_for(world_settings: &Value) -> Option<Self> {
        let sizes = Sizes::of(world_settings)?;
        let is_own = sizes.cell_size.is_some() && sizes.load_range.is_some();
        sizes.known().filter(|_| !is_own)
    }

    /// The sizes a level has, as far as its `world_settings` say. `None` for one
    /// that does not stream, and while nothing was picked for it yet.
    pub fn known_for(world_settings: &Value) -> Option<Self> {
        Sizes::of(world_settings)?.known()
    }

    /// Whether a level leaves both of its sizes to the engine.
    pub fn picks_both(world_settings: &Value) -> bool {
        Sizes::of(world_settings).is_some_and(Sizes::picks_both)
    }

    /// Whether a level with these `world_settings` streams.
    pub fn is_on(world_settings: &Value) -> bool {
        // A level that is split into regions always streams.
        [Self::ENABLED_KEY, Self::SPLIT_KEY]
            .iter()
            .any(|key| world_settings.get(key).and_then(Value::as_bool) == Some(true))
    }
}

/// An object as large as its cell is about 14 degrees wide when it appears at
/// this many cells away. With 2 it would be 28, and seen to pop in.
const RANGE_IN_CELLS: f64 = 4.0;

/// The cell sizes that are tried before the default, in metres, largest first.
/// The largest is the largest that was compared on generated levels. None is
/// below the default: automatic sizes never show less than the fixed ones.
const LARGER_CELLS: [f64; 2] = [256.0, 128.0];

/// How many objects may be in range. A guess, near what the default sizes have
/// in range in generated cities (1,500 to 3,300).
const MOST_IN_RANGE: usize = 2_000;

/// How many objects may be in range with cells of `size` in a level that has
/// cells of `kept`: a quarter more before it leaves its size for smaller ones,
/// and a quarter fewer before it gets larger ones. The quarter is a guess.
fn limit(size: f64, kept: Option<f64>) -> usize {
    match kept {
        Some(kept) if size == kept => MOST_IN_RANGE + MOST_IN_RANGE / 4,
        Some(kept) if size > kept => MOST_IN_RANGE - MOST_IN_RANGE / 4,
        _ => MOST_IN_RANGE,
    }
}

/// The side of the tiles a level is looked at in, in metres: the same for every
/// size that is tried, so that they are compared at the same places. A guess:
/// the range of the default sizes.
const TILE: f64 = 256.0;

/// At how many places the objects are counted. It bounds the work for a large
/// level: each place looks at every unit. 32 is a guess.
const PLACES: usize = 32;

/// The sizes as a level has them; `None` is for the engine to pick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sizes {
    cell_size: Option<f64>,
    load_range: Option<f64>,
    /// What the engine picked before, one of the sizes it picks from.
    kept: Option<f64>,
}

impl Sizes {
    /// `None` for a level that does not stream.
    pub(super) fn of(world_settings: &Value) -> Option<Self> {
        let metres = |key: &str, default: f64| {
            let value = world_settings.get(key);
            if value.and_then(Value::as_str) == Some(StreamingSettings::AUTO) {
                return None;
            }
            let metres = value
                .and_then(Value::as_f64)
                .filter(|metres| metres.is_finite() && *metres >= 1.0);
            Some(metres.unwrap_or(default))
        };
        let default = StreamingSettings::DEFAULT;
        StreamingSettings::is_on(world_settings).then(|| Self {
            cell_size: metres(StreamingSettings::CELL_SIZE_KEY, default.cell_size),
            load_range: metres(StreamingSettings::LOAD_RANGE_KEY, default.load_range),
            kept: world_settings
                .get(StreamingSettings::PICKED_KEY)
                .and_then(Value::as_f64)
                .filter(|size| LARGER_CELLS.contains(size) || *size == default.cell_size),
        })
    }

    fn picks_both(self) -> bool {
        self.cell_size.is_none() && self.load_range.is_none()
    }

    /// The sizes in metres. `tree` is the level as its file has it, before
    /// anything in it is kept for a save.
    pub(super) fn settle(self, tree: &Tree) -> StreamingSettings {
        self.known().unwrap_or_else(|| pick(&spots(tree), None))
    }

    /// The sizes in metres that the level is to have from now on: what the
    /// engine picked before may not fit it any more.
    pub(super) fn review(self, tree: &Tree) -> StreamingSettings {
        if self.picks_both() {
            return pick(&spots(tree), self.kept);
        }
        self.settle(tree)
    }

    /// The sizes in metres, unless the engine has to look at the level first.
    fn known(self) -> Option<StreamingSettings> {
        Some(match (self.cell_size, self.load_range) {
            (Some(cell_size), Some(load_range)) => StreamingSettings {
                cell_size,
                load_range,
            },
            // Small cells do not bring the range below the default one.
            (Some(cell_size), None) => StreamingSettings {
                cell_size,
                load_range: (cell_size * RANGE_IN_CELLS).max(StreamingSettings::DEFAULT.load_range),
            },
            (None, Some(load_range)) => StreamingSettings {
                cell_size: (load_range / RANGE_IN_CELLS).max(1.0),
                load_range,
            },
            (None, None) => StreamingSettings::of_cell(self.kept?),
        })
    }
}

/// Something that streams as one, as far as picking a size asks.
#[derive(Clone, Copy)]
struct Spot {
    /// The space it is in, as [`super::Cell::frame`]; `centre` is in its axes.
    space: usize,
    centre: [f64; 3],
    /// In metres.
    diagonal: f64,
    /// From how far it is wanted, whatever its size.
    wanted: Wanted,
    /// How many objects with components it has.
    objects: usize,
}

/// Everything that comes and goes by distance. What stays in the world is not
/// in it, because no size changes that. References between objects are not
/// followed: which of them keep an object depends on the size.
fn spots(tree: &Tree) -> Vec<Spot> {
    let (tops, _) = tree.split(StreamingSettings::DEFAULT);
    let by_distance = tops.into_iter().filter(|top| !tree.leaves_with_layer(*top));
    by_distance
        .map(|top| Spot {
            space: tree.frame_of[top],
            centre: tree.subtree[top].bounds.centre(),
            diagonal: tree.subtree[top].bounds.diagonal(),
            wanted: tree.subtree[top].wanted,
            objects: tree.with_components(top),
        })
        .collect()
}

/// The largest cells with few enough objects in range of the median place
/// ([`limit`]), or the default. `kept` is the size of its cells until now.
fn pick(spots: &[Spot], kept: Option<f64>) -> StreamingSettings {
    let places = places(spots);
    let fits = |settings: &StreamingSettings| {
        let ranges: Vec<f64> = spots
            .iter()
            .map(|spot| {
                let level = spot.wanted.grid_level(spot.diagonal, *settings);
                settings.load_range * level.exp2()
            })
            .collect();
        let mut counts: Vec<usize> = places
            .iter()
            .map(|(space, place)| {
                let near = spots.iter().zip(&ranges).filter(|(spot, range)| {
                    let at = Box3::sphere(spot.centre, 0.0);
                    spot.space == *space && at.distance_to(*place) <= **range
                });
                near.map(|(spot, _)| spot.objects).sum()
            })
            .collect();
        counts.sort_unstable();
        // The median: one dense town does not set the size for a wide country.
        counts.get(counts.len() / 2).copied().unwrap_or(0) <= limit(settings.cell_size, kept)
    };
    let mut larger = LARGER_CELLS.into_iter().map(StreamingSettings::of_cell);
    larger.find(fits).unwrap_or(StreamingSettings::DEFAULT)
}

/// Where the objects in range are counted: the middle of what is in a tile, for
/// tiles spread over the land that has anything. Each is a space and a point in
/// its axes. A tile may come more than once in a small level.
fn places(spots: &[Spot]) -> Vec<(usize, [f64; 3])> {
    // In order, so that the same level has the same places.
    let mut tiles: BTreeMap<(usize, [i64; 3]), Box3> = BTreeMap::new();
    for spot in spots {
        let tile = spot.centre.map(|c| (c / TILE).floor() as i64);
        let content = tiles.entry((spot.space, tile)).or_insert(Box3::EMPTY);
        *content = content.with(Box3::sphere(spot.centre, 0.0));
    }
    let tiles: Vec<_> = tiles
        .into_iter()
        .map(|((space, _), content)| (space, content.centre()))
        .collect();
    if tiles.is_empty() {
        return Vec::new();
    }
    // Not every n-th: in a square level those can all lie on one edge.
    // Multiples of the golden ratio, as a fraction of 2^64, never line up.
    let place = |n: u64| {
        let part = u128::from(n.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        tiles[((part * tiles.len() as u128) >> 64) as usize]
    };
    (1..=PLACES as u64).map(place).collect()
}

impl PreparedLevelFile {
    /// Put the numbers the engine picks in place of automatic sizes. Call it
    /// before a save or a zone changes the level's objects, so that the sizes
    /// are those of a new game. It does nothing when no size is automatic, and
    /// decodes every component when the level does not say what was picked: for
    /// a worker.
    pub fn settle_streaming_sizes(&mut self) {
        let Some(sizes) = Sizes::of(&self.file.world_settings) else {
            return;
        };
        if sizes.cell_size.is_some() && sizes.load_range.is_some() {
            return;
        }
        if let Some(settings) = sizes.known() {
            self.set_streaming_sizes(settings);
            return;
        }
        // The tree relies on parents that come before their children. Whether
        // the level loads at all is asked once it is patched.
        let mut seen = HashSet::new();
        let in_order = self.file.objects.iter().all(|object| {
            let parent = object.parent.as_deref();
            parent.is_none_or(|parent| seen.contains(parent)) && seen.insert(object.id.as_str())
        });
        if !in_order {
            return;
        }
        // The sizes are those of a level that is split.
        let mut built = self.clone();
        built.build_classes();
        self.set_streaming_sizes(sizes.settle(&Tree::of(&built.file, &own_reaches())));
    }

    fn set_streaming_sizes(&mut self, settings: StreamingSettings) {
        let world_settings = &mut Arc::make_mut(&mut self.file).world_settings;
        world_settings[StreamingSettings::CELL_SIZE_KEY] = json!(settings.cell_size);
        world_settings[StreamingSettings::LOAD_RANGE_KEY] = json!(settings.load_range);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `side` by `side` objects of 2 m, `apart` metres from each other.
    fn field(side: usize, apart: f64, corner: f64) -> Vec<Spot> {
        let at = |n: usize| corner + n as f64 * apart;
        (0..side * side)
            .map(|n| Spot {
                space: 0,
                centre: [at(n / side), 0.0, at(n % side)],
                diagonal: 2.0,
                wanted: Wanted::of(0.0, None),
                objects: 1,
            })
            .collect()
    }

    fn sizes(spots: &[Spot]) -> (f64, f64) {
        let settings = pick(spots, None);
        (settings.cell_size, settings.load_range)
    }

    #[test]
    fn denser_levels_get_smaller_cells() {
        assert_eq!(sizes(&[]), (256.0, 1024.0));
        assert_eq!(sizes(&field(20, 25.0, 0.0)), (256.0, 1024.0), "a village");
        assert_eq!(sizes(&field(64, 48.0, 0.0)), (256.0, 1024.0));
        assert_eq!(sizes(&field(96, 32.0, 0.0)), (128.0, 512.0));
        assert_eq!(sizes(&field(100, 8.0, 0.0)), (64.0, 256.0));
    }

    #[test]
    fn a_level_keeps_its_size_until_the_count_is_clearly_past_the_limit() {
        // Everything at one place: the count is that of the objects.
        let level = |objects| {
            vec![Spot {
                objects,
                ..field(1, 1.0, 0.0)[0]
            }]
        };
        let with = |objects, kept| pick(&level(objects), kept).cell_size;
        assert_eq!(with(2_000, None), 256.0);
        assert_eq!(with(2_001, None), 64.0);
        for kept in [256.0, 128.0] {
            assert_eq!(with(2_001, Some(kept)), kept, "one lamp more");
            assert_eq!(with(2_500, Some(kept)), kept);
            assert_eq!(with(2_501, Some(kept)), 64.0);
        }
        assert_eq!(with(1_999, Some(64.0)), 64.0, "a few fewer");
        assert_eq!(with(1_501, Some(128.0)), 128.0);
        assert_eq!(with(1_500, Some(128.0)), 256.0);
    }

    #[test]
    fn a_level_says_what_was_picked_for_it() {
        let level = |cell: Value, range: Value, picked: Value| {
            json!({
                "level_streaming": true,
                "streaming_cell_size": cell,
                "streaming_load_range": range,
                "streaming_picked_cell_size": picked,
            })
        };
        let of = |level: &Value| {
            let sizes = StreamingSettings::picked_for(level)?;
            Some((sizes.cell_size, sizes.load_range))
        };
        let auto = || json!("auto");
        assert_eq!(
            of(&level(auto(), auto(), json!(128.0))),
            Some((128.0, 512.0))
        );
        assert_eq!(of(&level(auto(), auto(), json!(null))), None);
        assert_eq!(
            of(&level(auto(), auto(), json!(100.0))),
            None,
            "none it picks"
        );
        // Half automatic, it follows the number and not what was picked.
        let half = level(json!(100.0), auto(), json!(128.0));
        assert_eq!(of(&half), Some((100.0, 400.0)));
        assert!(!StreamingSettings::picks_both(&half));
        assert_eq!(of(&level(json!(32.0), json!(90.0), json!(128.0))), None);
        assert_eq!(of(&json!({})), None);
    }

    #[test]
    fn what_is_wanted_from_afar_counts_from_afar() {
        let near = field(96, 32.0, 0.0);
        let mut large = near.clone();
        large.iter_mut().for_each(|spot| spot.diagonal = 256.0);
        assert_eq!(sizes(&large), (64.0, 256.0));
        for wanted in [Wanted::of(1000.0, None), Wanted::of(0.0, Some(1000.0))] {
            let mut from_afar = near.clone();
            from_afar.iter_mut().for_each(|spot| spot.wanted = wanted);
            assert_eq!(sizes(&from_afar), (64.0, 256.0));
        }
    }

    #[test]
    fn one_town_or_an_object_far_out_does_not_set_the_size() {
        let mut country = field(64, 128.0, 0.0);
        country.extend(field(60, 4.0, 4000.0));
        assert_eq!(sizes(&country), (256.0, 1024.0));
        let mut city = field(96, 32.0, 0.0);
        city.extend(field(1, 1.0, 1.0e9));
        assert_eq!(sizes(&city), (128.0, 512.0));
    }

    /// 32 by 32 tiles: every 32nd of them is on the same edge.
    #[test]
    fn a_square_level_is_not_judged_by_its_edge() {
        assert_eq!(sizes(&field(256, 32.0, 0.0)), (128.0, 512.0));
    }

    #[test]
    fn a_size_that_is_left_out_follows_the_other() {
        let tree = Tree::of(&Default::default(), &own_reaches());
        let settle = |cell_size, load_range| {
            let sizes = Sizes {
                cell_size,
                load_range,
                kept: Some(128.0),
            };
            let settings = sizes.settle(&tree);
            (settings.cell_size, settings.load_range)
        };
        assert_eq!(settle(Some(100.0), None), (100.0, 400.0));
        assert_eq!(settle(Some(16.0), None), (16.0, 256.0));
        assert_eq!(settle(None, Some(600.0)), (150.0, 600.0));
    }

    #[test]
    fn each_space_is_counted_by_itself() {
        // Each planet alone is sparse; laid over each other they would not be.
        let planet = |space| {
            field(64, 48.0, 0.0)
                .into_iter()
                .map(move |spot| Spot { space, ..spot })
        };
        let planets: Vec<Spot> = (1..=4).flat_map(planet).collect();
        assert_eq!(sizes(&planets), (256.0, 1024.0));
    }

    #[test]
    fn a_level_without_sizes_is_not_automatic() {
        let of = |cell: Value, range: Value| {
            let level = json!({
                "level_streaming": true,
                "streaming_cell_size": cell,
                "streaming_load_range": range,
            });
            let sizes = Sizes::of(&level).unwrap();
            (sizes.cell_size, sizes.load_range)
        };
        let fixed = (Some(64.0), Some(256.0));
        let bare = Sizes::of(&json!({ "level_streaming": true })).unwrap();
        assert_eq!((bare.cell_size, bare.load_range), fixed);
        assert_eq!(of(json!(0.5), json!("large")), fixed);
        assert_eq!(of(json!(10.0), json!("auto")), (Some(10.0), None));
        assert_eq!(of(json!("auto"), json!("auto")), (None, None));
        // Automatic sizes turn nothing on.
        for off in [json!({}), json!({ "level_streaming": false })] {
            let mut level = off;
            level["streaming_cell_size"] = json!("auto");
            level["streaming_load_range"] = json!("auto");
            assert_eq!(Sizes::of(&level), None);
        }
    }
}
