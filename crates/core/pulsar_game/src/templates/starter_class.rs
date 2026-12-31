//! A class of your game. Build & Run once, then drag the class from
//! `.pulsar/build/classes/` into a level: it turns the object it is on.

use pulsar::prelude::*;
use pulsar::scene::Transform;

#[pulsar::class(manual_default)]
pub struct StarterClass {
    /// Shown in the Properties panel and saved with the level.
    #[property]
    pub degrees_per_second: f32,
    /// State of the running game: it starts fresh every time.
    turned: f32,
}

impl Default for StarterClass {
    fn default() -> Self {
        Self {
            degrees_per_second: 90.0,
            turned: 0.0,
        }
    }
}

impl Class for StarterClass {
    /// The first frame of play.
    fn begin_play(&mut self, _cx: &mut Cx) {}

    /// Every frame.
    fn tick(&mut self, cx: &mut Cx, delta_seconds: f32) {
        self.turned = (self.turned + self.degrees_per_second * delta_seconds) % 360.0;
        let turned = self.turned;
        cx.edit::<Transform, _>(|transform| transform.get_mut().rotation[1] = turned);
    }
}
