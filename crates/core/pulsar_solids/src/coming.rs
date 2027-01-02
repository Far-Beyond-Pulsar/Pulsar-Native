//! Ground that is on its way ([`pulsar_places::coming`]), as a source.

use pulsar_places::coming::ComingGround;
use pulsar_scenedb::{Entity, World};

use crate::{
    ColumnArea, PlacedSource, Placement, Region, SolidColumns, SolidSource, SolidsRegistration,
};

impl SolidSource for ComingGround {
    /// Its things are components with colliders of their own once it is there.
    /// What is out of the world is known by nobody else either.
    fn columns(&self, _: &ColumnArea, _: &mut SolidColumns) -> bool {
        true
    }

    fn changes(&self, cursor: u64, out: &mut Vec<Region>) -> u64 {
        ComingGround::changes(self, cursor, out)
    }

    fn coming(&self) -> Option<Region> {
        self.bounds()
    }

    fn all_coming(&self, out: &mut Vec<Region>) {
        self.places(out);
    }

    fn spaces(&self, out: &mut Vec<(Entity, Placement)>) {
        ComingGround::spaces(self, out);
    }

    fn comes_with(&self, place: &Region) -> Option<Entity> {
        ComingGround::comes_with(self, place)
    }
}

fn sources(world: &World, out: &mut Vec<PlacedSource>) {
    if let Some(ground) = pulsar_places::coming::ground(world) {
        out.push(PlacedSource {
            id: 0,
            of: None,
            source: ground,
        });
    }
}

pulsar_plugins::inventory::submit! {
    SolidsRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "level_streaming.awaited",
        sources,
    }
}
