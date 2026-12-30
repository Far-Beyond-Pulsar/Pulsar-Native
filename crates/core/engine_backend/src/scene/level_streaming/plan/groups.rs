//! Which subtrees go together: an object that names another by id finds it
//! whenever it is itself in the world.
//!
//! Subtrees whose objects name each other are one unit, as long as that is
//! small. Whatever something that stays names stays as well, and so does what
//! the members of a group that would be too large name.

use std::collections::{BTreeMap, HashMap, HashSet};

use pulsar_scene::format::SceneFile;

use super::{Box3, KeptReason, StreamingSettings, Tree};

/// The most objects of a group. One that is larger would come in at once. The
/// value is a guess.
pub(super) const MOST_OBJECTS: usize = 256;

pub(super) struct Grouped {
    /// The tops of the subtrees of each unit, in the order of the file.
    pub(super) units: Vec<Vec<usize>>,
    /// The tops of what has components and stays whole.
    pub(super) held: Vec<usize>,
}

impl Tree {
    /// Around several subtrees of one space.
    pub(super) fn bounds_of(&self, tops: &[usize]) -> Box3 {
        tops.iter().fold(Box3::EMPTY, |around, top| {
            around.with(self.subtree[*top].bounds)
        })
    }

    /// Everything that streams, in units.
    pub(super) fn group(&mut self, file: &SceneFile, settings: StreamingSettings) -> Grouped {
        // Every round keeps at least one more object in the world.
        loop {
            let (mut tops, held) = self.split(settings);
            tops.sort_unstable();
            // Which of `tops` each object that streams is under.
            let mut under: Vec<Option<usize>> = vec![None; self.parent.len()];
            for (unit, top) in tops.iter().enumerate() {
                for object in self.objects_of(*top) {
                    under[object] = Some(unit);
                }
            }
            if self.keep_what_stays_names(file, &tops, &under) {
                continue;
            }
            let units = self.joined(&tops, &under);
            if self.keep_what_large_groups_name(&units, &tops, &under, settings) {
                continue;
            }
            return Grouped { units, held };
        }
    }

    /// Keep what the level and the objects that stay name. `false` when there
    /// is nothing more to keep.
    fn keep_what_stays_names(
        &mut self,
        file: &SceneFile,
        tops: &[usize],
        under: &[Option<usize>],
    ) -> bool {
        let mut names: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
        let mut next: Vec<(Option<usize>, usize)> = Vec::new();
        for (from, to) in self.named.iter().copied() {
            match (from, from.and_then(|from| under[from])) {
                // What its layer needs of the level is there when it comes.
                (Some(from), Some(unit)) if self.layer_of[from] == self.layer_of[to] => {
                    names.entry(unit).or_default().push((from, to))
                }
                _ => next.push((from, to)),
            }
        }
        // The first one that names an object is the reason that is told.
        next.reverse();
        let mut stay = HashSet::new();
        let mut any = false;
        while let Some((from, to)) = next.pop() {
            let Some(unit) = under[to] else {
                continue;
            };
            any = true;
            self.keep(to, || match from {
                Some(from) => KeptReason::ReferencedBy(file.objects[from].id.clone()),
                None => KeptReason::ReferencedByLevel,
            });
            // A folder may still go in parts: the next round sees which.
            if self.has_components[tops[unit]] && stay.insert(unit) {
                let named = names.remove(&unit).unwrap_or_default();
                next.extend(named.into_iter().map(|(from, to)| (Some(from), to)));
            }
        }
        any
    }

    /// The units that name each other, together.
    fn joined(&self, tops: &[usize], under: &[Option<usize>]) -> Vec<Vec<usize>> {
        let mut group: Vec<usize> = (0..tops.len()).collect();
        fn first(group: &mut [usize], mut unit: usize) -> usize {
            while group[unit] != unit {
                group[unit] = group[group[unit]];
                unit = group[unit];
            }
            unit
        }
        for (from, to) in &self.named {
            if let (Some(from), Some(to)) = (from.and_then(|from| under[from]), under[*to]) {
                let (from, to) = (first(&mut group, from), first(&mut group, to));
                group[from.max(to)] = from.min(to);
            }
        }
        let mut units: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (unit, top) in tops.iter().enumerate() {
            let first = first(&mut group, unit);
            units.entry(first).or_default().push(*top);
        }
        units.into_values().collect()
    }

    /// Keep what the members of groups that are too large name in each other.
    /// `false` when no group is.
    fn keep_what_large_groups_name(
        &mut self,
        units: &[Vec<usize>],
        tops: &[usize],
        under: &[Option<usize>],
        settings: StreamingSettings,
    ) -> bool {
        let large: HashSet<usize> = units
            .iter()
            .filter(|unit| unit.len() > 1 && self.is_too_large(unit, settings))
            .flatten()
            .copied()
            .collect();
        if large.is_empty() {
            return false;
        }
        for (from, to) in self.named.clone() {
            let (from, unit) = (from.and_then(|from| under[from]), under[to]);
            if from != unit && unit.is_some_and(|unit| large.contains(&tops[unit])) {
                self.keep(to, || KeptReason::GroupTooLarge);
            }
        }
        true
    }

    fn is_too_large(&self, unit: &[usize], settings: StreamingSettings) -> bool {
        let one_space = |top: &usize| self.frame_of[*top] == self.frame_of[unit[0]];
        if !unit.iter().all(one_space) {
            return true;
        }
        let widest = unit
            .iter()
            .map(|top| self.subtree[*top].bounds.diagonal())
            .fold(0.0, f64::max);
        let objects = unit.iter().map(|top| self.objects_of(*top).len());
        self.bounds_of(unit).diagonal() > settings.cell_size.max(2.0 * widest)
            || objects.sum::<usize>() > MOST_OBJECTS
    }

    /// Keep the objects whose ids are in `kept`. One in a layer may leave all
    /// the same. Only a folder there stays, an object without a component under
    /// nothing but such objects. Of the objects a save speaks of, `saved`, only
    /// folders stay.
    pub(super) fn keep_for_save(
        &mut self,
        file: &SceneFile,
        kept: &HashSet<String>,
        saved: &HashSet<String>,
    ) {
        let mut is_folder: Vec<bool> = Vec::with_capacity(file.objects.len());
        for (index, object) in file.objects.iter().enumerate() {
            let in_folder = self.parent[index].is_none_or(|parent| is_folder[parent]);
            is_folder.push(in_folder && !self.has_components[index]);
            let is_kept = kept.contains(&object.id);
            let stays = if is_folder[index] {
                is_kept || saved.contains(&object.id)
            } else {
                is_kept && self.layer_of[index] == 0
            };
            if stays {
                self.keep(index, || KeptReason::KeptBySave);
            }
        }
    }

    /// `object` and everything it is under stays in the world.
    fn keep(&mut self, object: usize, reason: impl FnOnce() -> KeptReason) {
        self.reasons[object].get_or_insert_with(reason);
        let mut above = Some(object);
        while let Some(at) = above {
            self.subtree[at].streams = false;
            above = self.parent[at];
        }
    }
}
