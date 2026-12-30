//! A made-up component with a log, for tests: numbers that several servers
//! write down, in one order.

use std::collections::BTreeMap;
use std::sync::Arc;

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use engine_class_derive::{engine_class, register_world_component};
use pulsar_class::replication::{Entries, Heads, ReplicatedLogRegistration, MAX_PIECE};
use pulsar_scenedb::{Entity, World};

use crate::tick::TickLoop;

/// What the entries of an author are: where each is in the order of all, and
/// its number.
type Page = Vec<(u32, u32)>;

#[engine_class(category = "Test", default, clone, debug, serialize, deserialize)]
struct Diary {
    #[property]
    pub enabled: bool,
    pub pages: BTreeMap<u32, Page>,
}

#[register_world_component]
impl Diary {}

const LINE: usize = 8;

impl Diary {
    fn heads(&self) -> Heads {
        let pages = self.pages.iter();
        pages
            .map(|(author, page)| (*author, page.len() as u32))
            .collect()
    }

    /// All lines in their order, each with who wrote it.
    fn lines(&self) -> Vec<(u32, u32, u32)> {
        let pages = self.pages.iter();
        let lines = pages.flat_map(|(author, page)| {
            let author = *author;
            page.iter()
                .map(move |(order, line)| (*order, author, *line))
        });
        let mut lines: Vec<_> = lines.collect();
        lines.sort_unstable();
        lines
    }
}

fn each(world: &World, log: &mut dyn FnMut(Entity)) {
    (world.query::<&Diary>()).for_each(|(entity, _)| log(entity));
}

fn heads(world: &World, entity: Entity) -> Arc<Heads> {
    let diary = world.get::<Diary>(entity);
    Arc::new(diary.map(Diary::heads).unwrap_or_default())
}

fn since(world: &World, entity: Entity, from: &Heads, say: &mut dyn FnMut(Entries)) {
    let Some(diary) = world.get::<Diary>(entity) else {
        return;
    };
    for (author, page) in &diary.pages {
        let mut first = from.of(*author);
        let new = page.get(first as usize..).unwrap_or_default();
        for lines in new.chunks(MAX_PIECE / LINE) {
            let words = lines.iter().flat_map(|(order, line)| [*order, *line]);
            say(Entries {
                author: *author,
                first: first + 1,
                count: lines.len() as u32,
                bytes: words.flat_map(u32::to_le_bytes).collect(),
            });
            first += lines.len() as u32;
        }
    }
}

fn hear(world: &mut World, entity: Entity, anew: bool, all: &[Entries]) -> Result<(), String> {
    let mut diary = world.get_mut::<Diary>(entity).ok_or("no diary")?;
    if anew {
        diary.pages.clear();
    }
    for entries in all {
        let known = entries.known_to(&diary.heads()).ok_or("some are missing")?;
        let words = entries.bytes.as_chunks::<4>().0;
        let words: Vec<u32> = words.iter().map(|word| u32::from_le_bytes(*word)).collect();
        let lines = words.chunks_exact(2).map(|line| (line[0], line[1]));
        let page = diary.pages.entry(entries.author).or_default();
        page.extend(lines.skip(known as usize));
    }
    Ok(())
}

fn digest(world: &World, entity: Entity) -> u64 {
    let lines = world.get::<Diary>(entity).map(Diary::lines);
    let words = lines.into_iter().flatten().flat_map(|(a, b, c)| [a, b, c]);
    words.fold(0, |hash, word| {
        (hash ^ u64::from(word)).wrapping_mul(0x100_0000_01b3)
    })
}

pulsar_reflection::inventory::submit! {
    ReplicatedLogRegistration {
        origin: pulsar_plugins::engine_origin!(),
        class: "Diary",
        each,
        base: |_, _| 0,
        heads,
        since,
        hear,
        digest,
    }
}

/// Have `author` write `lines` into the diary of `object`, which gets one if it
/// has none.
pub(crate) fn write(
    game: &TickLoop,
    object: &str,
    author: u32,
    lines: impl IntoIterator<Item = u32>,
) {
    let mut store = game.scene_store.write_traced();
    let object = store.world.entity_for(object).expect("in the level");
    let known = pulsar_scene_model::attachments::instances(&store.world, object);
    let known = known
        .into_iter()
        .find(|it| store.world.get::<Diary>(*it).is_some());
    let diary = known.unwrap_or_else(|| {
        pulsar_world_registry::attach_value(&mut store.world, object, Diary::default())
            .expect("a component")
    });
    let mut diary = store.world.get_mut::<Diary>(diary).expect("a diary");
    let last = diary.lines().last().map_or(0, |(order, ..)| *order);
    let lines = (last + 1..).zip(lines);
    let page = diary.pages.entry(author).or_default();
    page.extend(lines);
    if page.is_empty() {
        diary.pages.remove(&author);
    }
}

/// What the diary of `object` says, in order.
pub(crate) fn lines(game: &TickLoop, object: &str) -> Vec<u32> {
    let store = game.scene_store.read_traced();
    let world = &store.world;
    let object = world.entity_for(object);
    let known = object.map(|o| pulsar_scene_model::attachments::instances(world, o));
    let mut known = known.into_iter().flatten();
    let diary = known.find_map(|it| world.get::<Diary>(it));
    let lines = diary.map(Diary::lines).unwrap_or_default();
    lines.into_iter().map(|(.., line)| line).collect()
}

/// How many lines of each author the diary of `object` has.
pub(crate) fn pages(game: &TickLoop, object: &str) -> Vec<(u32, u32)> {
    let store = game.scene_store.read_traced();
    let world = &store.world;
    let object = world.entity_for(object);
    let known = object.map(|o| pulsar_scene_model::attachments::instances(world, o));
    let mut known = known.into_iter().flatten();
    let diary = known.find_map(|it| world.get::<Diary>(it));
    diary.map_or_else(Vec::new, |diary| diary.heads().iter().collect())
}
