//! Unloading a layer: all of it goes out of the world, what play changed in it
//! is forgotten, and then it is what was asked for since ([`layers::unload`]).
//!
//! It goes out through the grid, as a layer that is turned off does, so whoever
//! listens hears that its cells left and came back, but not of a cell that did
//! both in one step ([`super::events::CellChanges`]). Only when all of it is out
//! is it turned on again: a cell that is partly in the world is never both.

use std::collections::HashSet;

use pulsar_scenedb::stream::{ChunkState, Keep};
use pulsar_scenedb::World;

use super::bodies::bodies_of;
use super::layers::{self, LayerState};
use super::run::{Presence, Work};
use super::LevelStreaming;
use crate::scene::SceneWorldExt as _;

/// Of the layers that were unloaded, for whoever else writes down what play did
/// ([`LevelStreaming::take_unloaded`]).
#[derive(Default)]
pub struct Unloaded {
    /// The ids of all their objects.
    pub objects: HashSet<String>,
    /// Those of them that play had taken out of the world for good.
    pub missing: Vec<String>,
}

/// Which layers are on their way out to be forgotten.
pub(super) struct Unloads {
    /// Of each layer, how often it was forgotten so far.
    done: Vec<u32>,
    now: Vec<bool>,
    /// The units of theirs that are in the world as they were before.
    units: HashSet<usize>,
    /// Objects that are not here because they are somewhere else, so that
    /// forgetting what play did does not bring them back.
    elsewhere: HashSet<String>,
    /// What [`LevelStreaming::take_unloaded`] has not said yet.
    news: Unloaded,
}

impl Unloads {
    pub(super) fn new(layers: usize) -> Self {
        Self {
            done: vec![0; layers],
            now: vec![false; layers],
            units: HashSet::new(),
            elsewhere: HashSet::new(),
            news: Unloaded::default(),
        }
    }

    pub(super) fn any(&self) -> bool {
        self.now.contains(&true)
    }

    /// Whether `layer`, counted from 1, is on its way out.
    pub(super) fn is_in(&self, layer: usize) -> bool {
        layer.checked_sub(1).is_some_and(|at| self.now[at])
    }

    /// Whether `unit` is to go and be forgotten.
    pub(super) fn has(&self, unit: usize) -> bool {
        self.units.contains(&unit)
    }

    /// `unit` goes now. Returns whether it is to be forgotten.
    pub(super) fn forgot(&mut self, unit: usize) -> bool {
        self.units.remove(&unit)
    }
}

impl LevelStreaming {
    /// Forget what play changed in the layers that were unloaded since the last
    /// call, and let them go out. [`Self::follow_layers`] does it too; whoever
    /// writes down what play did calls it before.
    pub fn follow_unloads(&mut self, world: &World) {
        if self.layers.is_empty() {
            return;
        }
        let asked = layers::asked(world, &self.plan.layers);
        for (number, asked) in asked.into_iter().enumerate() {
            if self.unloads.done[number] != asked.forgets {
                self.unloads.done[number] = asked.forgets;
                self.forget(world, number + 1);
            }
        }
    }

    fn forget(&mut self, world: &World, layer: usize) {
        for (number, cell) in self.plan.cells.iter().enumerate() {
            if cell.layer != layer {
                continue;
            }
            // Its objects are partly here, and as play had left them.
            let comes_in = matches!(self.work.get(&number), Some(Work::Load(_)));
            for unit in cell.units.clone() {
                if comes_in || self.units[unit] != Presence::Out {
                    self.unloads.units.insert(unit);
                }
                self.changed.remove(&unit);
                if let Some(sharing) = &mut self.sharing {
                    sharing.touch(unit);
                }
            }
        }
        let objects = self.objects_in(layer);
        self.forget_scripts(&objects.iter().cloned().collect());
        for id in objects {
            if self.unloads.elsewhere.contains(&id) {
                continue;
            }
            let is_here = self.units[self.plan.unit_of[&id]] != Presence::Out;
            if self.destroyed.remove(&id) || is_here && world.entity_for(&id).is_none() {
                self.unloads.news.missing.push(id.clone());
            }
            self.unloads.news.objects.insert(id);
        }
        self.far_is_old();
        self.unloads.now[layer - 1] = true;
        self.layers[layer - 1] = LayerState::Off;
        self.grid.set_layer(layer, LayerState::Off, Keep::Nothing);
        self.sweep(layer);
    }

    /// Whether `layer` is still on its way out. When it is not, it can be what is
    /// `asked` of it now.
    pub(super) fn is_unloading(&mut self, layer: usize, asked: LayerState) -> bool {
        if !self.unloads.is_in(layer) {
            return false;
        }
        if self.is_partly_in(layer) {
            return true;
        }
        self.unloads.now[layer - 1] = false;
        let cells = self.plan.cells.iter().filter(|cell| cell.layer == layer);
        for unit in cells.flat_map(|cell| cell.units.clone()) {
            self.unloads.units.remove(&unit);
        }
        // Play may have destroyed one more while it was going.
        let elsewhere = &self.unloads.elsewhere;
        let all = self.objects_in(layer).into_iter();
        let all: Vec<String> = all.filter(|id| !elsewhere.contains(id)).collect();
        self.unloads.news.objects.extend(all);
        if asked != LayerState::On {
            // Also what was brought in again meanwhile.
            self.sweep(layer);
        }
        false
    }

    /// Whether something of `layer`, which is being unloaded, is still to be
    /// taken out.
    pub(super) fn is_partly_in(&self, layer: usize) -> bool {
        let of_layer = |cell: usize| self.plan.cells[cell].layer == layer;
        let mut is_in = self.work.keys().any(|cell| of_layer(*cell))
            || self.leftover.iter().any(|(cell, _)| of_layer(*cell));
        is_in |= (0..self.plan.cells.len()).any(|cell| of_layer(cell) && self.is_held(cell));
        // What outlasted its cell waits for that to be read again.
        let late = self.late.iter().chain(&self.late_next);
        let late = late.chain(self.arrived.iter().map(|(cell, _)| cell));
        is_in |= late.copied().any(of_layer);
        self.grid.grid.visit_loaded(&mut |chunk, state| {
            is_in |= state == ChunkState::Active && of_layer(self.grid.cell(chunk));
        });
        is_in
    }

    /// Whether the layer of `cell` is on its way out only to be on again.
    pub(super) fn comes_back(&self, world: &World, cell: usize) -> bool {
        let layer = self.plan.cells[cell].layer;
        self.unloads.is_in(layer) && layers::is_on(world, &self.plan.layers[layer - 1])
    }

    /// The layers on their way out only to be on again that have something solid
    /// where a body is.
    pub(super) fn layers_to_reset_now(&self, world: &World) -> Vec<usize> {
        if !self.unloads.any() || !self.grid.has_ground {
            return Vec::new();
        }
        let names = (1..).zip(&self.plan.layers);
        let back =
            names.filter(|(layer, name)| self.unloads.is_in(*layer) && layers::is_on(world, name));
        let mut back: Vec<usize> = back.map(|(layer, _)| layer).collect();
        if back.is_empty() {
            return back;
        }
        let reaches = self.grid.reaches(&bodies_of(world));
        back.retain(|layer| {
            let mut cells = self.plan.cells.iter().filter(|cell| cell.layer == *layer);
            cells.any(|cell| {
                let mut reaches = reaches[cell.frame].iter();
                reaches.any(|(at, reach)| cell.solid.distance_to(*at) <= *reach)
            })
        });
        back
    }

    /// Whether the object `stable_id` is in the world, or was, as play left it,
    /// and is to be forgotten: a save does not speak of it.
    pub fn is_to_be_forgotten(&self, stable_id: &str) -> bool {
        let unit = self.plan.unit_of.get(stable_id);
        unit.is_some_and(|unit| self.unloads.has(*unit))
            && !self.unloads.elsewhere.contains(stable_id)
    }

    /// Whether [`Self::is_to_be_forgotten`] says so of anything.
    pub fn has_to_forget(&self) -> bool {
        !self.unloads.units.is_empty()
    }

    /// What was unloaded since the last call. A layer is said when it begins to
    /// go out, and again when it is out.
    pub fn take_unloaded(&mut self) -> Option<Unloaded> {
        let news = std::mem::take(&mut self.unloads.news);
        (!news.objects.is_empty()).then_some(news)
    }

    /// The object `stable_id` of the level went where another server has it: no
    /// layer that is unloaded brings it back here, also one that is on its way
    /// out. If it comes back it is not the streaming's any more.
    pub fn went_elsewhere(&mut self, stable_id: String) {
        if !self.is_of_level(&stable_id) {
            return;
        }
        self.unloads.news.objects.remove(&stable_id);
        self.unloads.news.missing.retain(|id| *id != stable_id);
        self.destroyed.insert(stable_id.clone());
        self.far_is_old();
        self.unloads.elsewhere.insert(stable_id);
    }

    /// The ids of the objects in the layer `name`, in no order: those that are
    /// this server's, and those that went [elsewhere](Self::went_elsewhere). It
    /// looks at every object that streams.
    pub fn objects_of_layer(&self, name: &str) -> (Vec<String>, Vec<String>) {
        let layer = self.plan.layers.iter().position(|layer| layer == name);
        let objects = layer.map_or_else(Vec::new, |at| self.objects_in(at + 1));
        let is_here = |id: &String| !self.unloads.elsewhere.contains(id);
        objects.into_iter().partition(is_here)
    }

    fn objects_in(&self, layer: usize) -> Vec<String> {
        let cells = self.plan.cells.iter().filter(|cell| cell.layer == layer);
        let units: HashSet<usize> = cells.flat_map(|cell| cell.units.clone()).collect();
        let all = self.plan.unit_of.iter();
        let all = all.filter(|(_, unit)| units.contains(unit));
        all.map(|(id, _)| id.clone()).collect()
    }
}
