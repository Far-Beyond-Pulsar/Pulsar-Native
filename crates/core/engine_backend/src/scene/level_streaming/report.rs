//! How it stands with each cell and for whom it is there, for a debug view.

use std::time::Duration;

use pulsar_scenedb::stream::{ChunkReport, ChunkState, Holder};

use super::events::CellInfo;
use super::layers::LayerState;
use super::run::{LevelStreaming, Work};

/// How far in a cell is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CellStage {
    /// It could not be read or put into the world. It is tried again once nothing
    /// has wanted it.
    Failed,
    /// It waits for its turn to be read.
    WaitsToRead,
    Reading,
    /// It is read and waits for its turn to come into the world.
    WaitsToEnter,
    /// Its layer is ready and not on: it is read, and no more.
    HeldByLayer,
    Entering,
    Loaded,
    /// Nothing wants it any more.
    Leaving,
}

/// Why a cell is there or is to come: of all reasons the one that comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellReason {
    /// Something moves on its ground or goes there.
    Body,
    /// It is near the source with this number, of those of the last step. The first
    /// is the viewer.
    Source(usize),
    /// It is near a source that running code added.
    Asked,
    /// Nothing keeps it.
    Nothing,
}

/// A cell of [`LevelStreaming::cell_reports`].
#[derive(Clone, Debug, PartialEq)]
pub struct CellReport {
    pub cell: CellInfo,
    /// `None` for the level itself.
    pub layer: Option<String>,
    pub scenery: bool,
    pub stage: CellStage,
    pub reason: CellReason,
    /// How long it has been at its stage; one that is out, since it was wanted.
    pub since: Duration,
    pub objects: usize,
    /// Its size on disk, once it is read. `None` while it is out, and for a level
    /// whose cells are all in memory.
    pub bytes: Option<u64>,
}

impl CellStage {
    fn of(report: &ChunkReport, layer: LayerState, is_begun: bool) -> Self {
        let is_held = report.holder != Holder::Nobody;
        match report.state {
            _ if report.failed => Self::Failed,
            _ if !is_held => Self::Leaving,
            ChunkState::Out if report.ordered => Self::Reading,
            ChunkState::Out => Self::WaitsToRead,
            ChunkState::Active if layer != LayerState::On => Self::Leaving,
            ChunkState::Active => Self::Loaded,
            ChunkState::Ready if layer == LayerState::Ready => Self::HeldByLayer,
            ChunkState::Ready if layer == LayerState::Off => Self::Leaving,
            ChunkState::Ready if report.ordered || is_begun => Self::Entering,
            ChunkState::Ready => Self::WaitsToEnter,
        }
    }
}

impl LevelStreaming {
    /// Every cell that is not out, and those that are out and wanted: what waits
    /// first, the longest at its stage before the others. It goes through all that
    /// the sources are near, so it is for a debug view and not for every tick.
    pub fn cell_reports(&self) -> Vec<CellReport> {
        let mut reports = Vec::new();
        self.grid.grid.visit_reports(&mut |report| {
            let number = self.grid.cell(report.chunk);
            let cell = &self.plan.cells[number];
            let layer = cell.layer.checked_sub(1);
            let state = layer.map_or(LayerState::On, |layer| self.layers[layer]);
            let is_begun = matches!(self.work.get(&number), Some(Work::Load(_)));
            let reason = match report.holder {
                Holder::Body => CellReason::Body,
                Holder::Source(key) => match self.grid.number_of(key) {
                    Some(number) => CellReason::Source(number),
                    None => CellReason::Asked,
                },
                Holder::Fixed | Holder::Nobody => CellReason::Nothing,
            };
            reports.push(CellReport {
                cell: self.info(report.chunk),
                layer: layer.map(|layer| self.plan.layers[layer].clone()),
                scenery: cell.scenery,
                stage: CellStage::of(&report, state, is_begun),
                reason,
                since: report.since,
                objects: cell.objects,
                bytes: (report.bytes > 0).then_some(report.bytes),
            });
        });
        reports.sort_by_key(|it| (it.stage, std::cmp::Reverse(it.since), it.cell.id));
        reports
    }
}
