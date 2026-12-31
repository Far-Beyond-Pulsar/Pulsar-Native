//! Where objects were a moment ago, for what a player did to what they saw.
//!
//! A player over a network sees the others a little in the past. When they
//! fire, the server hears of it later still, and by then a target that moves
//! is elsewhere. So the server keeps where objects were ([`Past`]), and while
//! it runs a call of that player ([`look_back`]), what asks where things are
//! can find them where the player saw them ([`moved`]).
//!
//! The objects themselves stay where they are: a question is asked of the
//! past, and what comes of it happens now. Who knows the network and who has
//! the colliders meet here, and neither knows the other.

use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;

use glam::{DQuat, DVec3};
use pulsar_scenedb::{Entity, World};

use crate::frames::world_pose_of;
use crate::world_ext::SceneWorldExt;

/// Two poses this near are one, in metres.
const SAME_PLACE: f64 = 1e-4;
/// Two rotations are one when their product is more than this.
const SAME_TURN: f64 = 1.0 - 1e-9;

/// Where an object is in the world, and how it is turned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub position: DVec3,
    pub rotation: DQuat,
}

impl Pose {
    /// Of `object` now; `None` when it is nowhere.
    pub fn of(world: &World, object: Entity) -> Option<Self> {
        let pose = world_pose_of(world, object)?.pose;
        Some(Self {
            position: pose.position,
            rotation: pose.rotation,
        })
    }

    /// Where what lies so on something at `ground` is in the world.
    fn on(&self, ground: &Self) -> Self {
        Self {
            position: ground.position + ground.rotation * self.position,
            rotation: ground.rotation * self.rotation,
        }
    }

    /// The way back from [`Self::on`].
    fn seen_from(&self, ground: &Self) -> Self {
        let back = ground.rotation.inverse();
        Self {
            position: back * (self.position - ground.position),
            rotation: back * self.rotation,
        }
    }

    fn between(&self, next: &Self, part: f64) -> Self {
        Self {
            position: self.position.lerp(next.position, part),
            rotation: self.rotation.slerp(next.rotation, part),
        }
    }

    fn is_as(&self, other: &Self) -> bool {
        self.position.distance_squared(other.position) < SAME_PLACE * SAME_PLACE
            && self.rotation.dot(other.rotation).abs() > SAME_TURN
    }
}

/// How an object lies on what it is on, or in the world when that is nothing.
///
/// What stands on a planet does not move there, however fast the planet is. And
/// what another server says of it is true there also when it comes late.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lies {
    pub on: Option<Entity>,
    pub pose: Pose,
}

impl Lies {
    /// How `object` lies on `ground` now. As `last` says, if it is still there:
    /// far out in the level nothing is exactly where it was.
    pub fn of(
        world: &World,
        object: Entity,
        ground: Option<Entity>,
        last: Option<Self>,
    ) -> Option<Self> {
        let pose = Pose::of(world, object)?;
        let below = ground.and_then(|ground| Some((ground, Pose::of(world, ground)?)));
        let now = match below {
            Some((ground, below)) => Self {
                on: Some(ground),
                pose: pose.seen_from(&below),
            },
            None => Self { on: None, pose },
        };
        let stayed = last.filter(|last| last.on == now.on && last.pose.is_as(&now.pose));
        Some(stayed.unwrap_or(now))
    }
}

/// How an object lay `then`, against how it lies `now`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shift {
    pub now: Pose,
    pub then: Pose,
}

impl Shift {
    /// Where the point of the object that is at `point` now was then.
    pub fn point_then(&self, point: DVec3) -> DVec3 {
        self.then.position + self.turn() * (point - self.now.position)
    }

    /// Where the point of the object that was at `point` then is now.
    pub fn point_now(&self, point: DVec3) -> DVec3 {
        self.now.position + self.turn().inverse() * (point - self.then.position)
    }

    /// Where something that is `now` was then, if it lay on the object.
    fn carry(&self, now: Pose) -> Pose {
        Pose {
            position: self.point_then(now.position),
            rotation: self.turn() * now.rotation,
        }
    }

    /// The other way.
    fn carry_back(&self, then: Pose) -> Pose {
        Pose {
            position: self.point_now(then.position),
            rotation: self.turn().inverse() * then.rotation,
        }
    }

    /// How it turned from now to then.
    pub fn turn(&self) -> DQuat {
        self.then.rotation * self.now.rotation.inverse()
    }
}

/// The objects that a question about the past finds elsewhere than they are.
pub type Moved = HashMap<Entity, Shift>;

/// Where objects were in the last moments. A moment is a number that grows,
/// such as the server's ticks. Only what moved in them costs anything.
#[derive(Clone, Debug, Default)]
pub struct Past {
    /// In each, the moments the object changed, and the last before the first
    /// of them. Between two it went evenly.
    tracks: HashMap<Entity, VecDeque<(u64, Lies)>>,
    newest: u64,
    /// The moment before the newest.
    before: u64,
    /// How many moments back it goes.
    span: f64,
    /// What each object is on or under, for those that are on something.
    grounds: HashMap<Entity, Entity>,
}

impl Past {
    /// It is `moment` now. What was more than `span` moments ago is forgotten.
    pub fn begin(&mut self, moment: u64, span: f64) {
        if moment < self.newest {
            // Another count.
            self.tracks.clear();
        }
        self.before = self.newest.min(moment);
        (self.newest, self.span) = (moment, span);
        let oldest = moment as f64 - span;
        self.grounds.clear();
        self.tracks.retain(|_, track| {
            // The last one that old says where it was at the oldest moment.
            while track.get(1).is_some_and(|(next, _)| *next as f64 <= oldest) {
                track.pop_front();
            }
            let last = track.back();
            last.is_some_and(|(last, _)| *last as f64 > oldest)
        });
    }

    /// `object` lies so `now`, at this moment, and `last` at the one before. What
    /// is known of it is `late` moments old.
    pub fn note(&mut self, object: Entity, last: Lies, now: Lies, late: u64) {
        let [before, newest] = [self.before, self.newest].map(|at| at.saturating_sub(late));
        let track = self.tracks.entry(object).or_default();
        if track.back().is_none_or(|(at, _)| *at < before) {
            track.push_back((before, last));
        }
        track.push_back((newest, now));
    }

    /// `object` is on the `ground` at this moment, as a player is on a planet: it
    /// goes along with that. Who is there sees everything from it, and to them it
    /// was never elsewhere.
    pub fn stands_on(&mut self, object: Entity, ground: Option<Entity>) {
        match ground {
            Some(ground) => self.grounds.insert(object, ground),
            None => self.grounds.remove(&object),
        };
    }

    /// The moment `at`, or the nearest it knows.
    fn known(&self, at: f64) -> f64 {
        let newest = self.newest as f64;
        at.clamp(newest - self.span, newest)
    }

    /// What was elsewhere at the moment `at`, with all that is under it, but
    /// for `except` and what is under those.
    fn moved(&self, world: &World, at: f64, except: &[Entity]) -> Moved {
        let mut then = Then {
            past: self,
            world,
            at: self.known(at),
            shifts: HashMap::new(),
        };
        let mut moved = Moved::new();
        // Who looks went along with their ground since.
        let stands_on = except.iter().find_map(|object| self.grounds.get(object));
        let ground = stands_on.and_then(|ground| then.shift_of(*ground));
        let is_left_out = |object: Entity| {
            let mut above = std::iter::successors(Some(object), |object| world.parent_of(*object));
            above.any(|object| except.contains(&object))
        };
        let is_known =
            |object: &Entity| self.tracks.contains_key(object) || self.grounds.contains_key(object);
        // Of what did not move by itself, the ground may have.
        let went_along = self.grounds.iter().filter(|(object, ground)| {
            !self.tracks.contains_key(object) && Some(*ground) != stands_on
        });
        let went_along = went_along.map(|(object, _)| object);
        for object in self.tracks.keys().chain(went_along) {
            let Some(Shift { now, then }) = then.shift_of(*object) else {
                continue;
            };
            let then = ground.map_or(then, |ground| ground.carry_back(then));
            if now.is_as(&then) || is_left_out(*object) {
                continue;
            }
            let shift = Shift { now, then };
            let mut under = vec![*object];
            while let Some(object) = under.pop() {
                moved.insert(object, shift);
                let children = world.children_of(Some(object)).into_iter();
                // What is known by itself has a shift of its own.
                under.extend(children.filter(|child| !except.contains(child) && !is_known(child)));
            }
        }
        moved
    }
}

/// Where objects were at one moment.
struct Then<'p> {
    past: &'p Past,
    world: &'p World,
    at: f64,
    /// What was worked out. `None`: it is nowhere, or is being worked out.
    shifts: HashMap<Entity, Option<Shift>>,
}

impl Then<'_> {
    fn shift_of(&mut self, object: Entity) -> Option<Shift> {
        if let Some(shift) = self.shifts.get(&object) {
            return *shift;
        }
        self.shifts.insert(object, None);
        let shift = Pose::of(self.world, object).map(|now| {
            let then = match self.past.tracks.get(&object) {
                Some(track) => self.pose_in(track),
                None => self.shift_below(object).map(|below| below.carry(now)),
            };
            let then = then.unwrap_or(now);
            Shift { now, then }
        });
        self.shifts.insert(object, shift);
        shift
    }

    /// How that moved which `object` is on or under.
    fn shift_below(&mut self, object: Entity) -> Option<Shift> {
        let world = self.world;
        if let Some(ground) = self.past.grounds.get(&object) {
            return self.shift_of(*ground);
        }
        // Not every parent is somewhere.
        let mut above = std::iter::successors(world.parent_of(object), |it| world.parent_of(*it));
        above.find_map(|above| self.shift_of(above))
    }

    fn pose_in(&mut self, track: &VecDeque<(u64, Lies)>) -> Option<Pose> {
        let at = self.at;
        let next = track.partition_point(|(moment, _)| *moment as f64 <= at);
        let Some((from, before)) = next.checked_sub(1).and_then(|last| track.get(last)) else {
            // It was not there yet.
            return self.in_world(&track.front()?.1);
        };
        let before = self.in_world(before);
        let Some((to, after)) = track.get(next) else {
            return before;
        };
        let part = (at - *from as f64) / (to - from) as f64;
        // What one of them was on may be gone.
        let Some(after) = self.in_world(after) else {
            return before;
        };
        Some(before.map_or(after, |before| before.between(&after, part)))
    }

    /// Where what lay so was: on its ground as that was then.
    fn in_world(&mut self, lies: &Lies) -> Option<Pose> {
        match lies.on {
            Some(ground) => Some(lies.pose.on(&self.shift_of(ground)?.then)),
            None => Some(lies.pose),
        }
    }
}

/// On an entity of its own, while the server runs what a player did.
struct LookingBack {
    past: Past,
    at: f64,
    except: Vec<Entity>,
    /// Made when somebody asks: most calls do not.
    moved: OnceLock<Moved>,
}

/// From here to [`look_ahead`], [`moved`] says what a player saw elsewhere at
/// the moment `at`. What is `except`, their own character and what they steer,
/// they see where it is.
pub fn look_back(world: &mut World, past: Past, at: f64, except: Vec<Entity>) {
    look_ahead(world);
    let looking = LookingBack {
        past,
        at,
        except,
        moved: OnceLock::new(),
    };
    let entity = world.spawn();
    world.insert(entity, looking);
}

/// Everything is where it is again. Returns what [`look_back`] took.
pub fn look_ahead(world: &mut World) -> Past {
    let looking = world.query::<&LookingBack>().next();
    let Some(entity) = looking.map(|(entity, _)| entity) else {
        return Past::default();
    };
    let looking = world.remove::<LookingBack>(entity);
    world.despawn(entity);
    looking.map(|looking| looking.past).unwrap_or_default()
}

/// The objects that who acts now saw elsewhere than they are. `None`: they see
/// them where they are, as everyone does who plays on this machine.
pub fn moved(world: &World) -> Option<&Moved> {
    let (_, looking) = world.query::<&LookingBack>().next()?;
    let LookingBack {
        past, at, except, ..
    } = looking;
    let moved = looking.moved.get_or_init(|| past.moved(world, *at, except));
    (!moved.is_empty()).then_some(moved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{Transform, TransformValue};
    use crate::world_ext::SpawnObject;

    fn at(x: f64, yaw: f32) -> TransformValue {
        TransformValue {
            position: [x, 0.0, 0.0],
            rotation: [0.0, yaw, 0.0],
            scale: [1.0; 3],
        }
    }

    fn object(world: &mut World, name: &str, place: TransformValue) -> Entity {
        let object = SpawnObject::new(name).with_id(name).with_transform(place);
        world.spawn_object(object).expect("a new object")
    }

    fn put(world: &mut World, object: Entity, place: TransformValue) {
        let mut transform = world.get_mut::<Transform>(object).expect("it is");
        *transform.get_mut() = place;
    }

    fn lies(world: &World, object: Entity, ground: Option<Entity>) -> Lies {
        Lies::of(world, object, ground, None).expect("it is")
    }

    /// Moments 1 to 20: `runner` stands until 10 and then goes 1 m in each.
    fn run(world: &mut World, runner: Entity, span: f64) -> Past {
        let mut past = Past::default();
        let mut last = lies(world, runner, None);
        for moment in 1..=20 {
            put(world, runner, at((moment.max(10) - 10) as f64, 0.0));
            past.begin(moment, span);
            let now = lies(world, runner, None);
            if now != last {
                past.note(runner, last, now, 0);
            }
            last = now;
        }
        past
    }

    /// Where `object` was seen at moment `at`.
    fn seen(world: &mut World, past: &Past, object: Entity, at: f64) -> Option<f64> {
        look_back(world, past.clone(), at, Vec::new());
        let shift = moved(world).and_then(|moved| moved.get(&object).copied());
        look_ahead(world);
        shift.map(|shift| shift.then.position.x)
    }

    #[test]
    fn an_object_is_found_where_it_was() {
        let mut world = World::new();
        let runner = object(&mut world, "runner", at(0.0, 0.0));
        let past = run(&mut world, runner, 15.0);
        assert_eq!(seen(&mut world, &past, runner, 15.0), Some(5.0));
        assert_eq!(seen(&mut world, &past, runner, 17.25), Some(7.25));
        assert_eq!(seen(&mut world, &past, runner, 10.5), Some(0.5));
        assert_eq!(seen(&mut world, &past, runner, 7.0), Some(0.0), "it stood");
        assert_eq!(seen(&mut world, &past, runner, 20.0), None, "it is there");
        assert_eq!(seen(&mut world, &past, runner, 99.0), None, "nobody knows");
        assert!(moved(&world).is_none(), "nobody looks back any more");
    }

    #[test]
    fn nobody_looks_back_further_than_the_span() {
        let mut world = World::new();
        let runner = object(&mut world, "runner", at(0.0, 0.0));
        let past = run(&mut world, runner, 4.5);
        for asked in [15.5, 12.0, 0.0, -1e300] {
            assert_eq!(seen(&mut world, &past, runner, asked), Some(5.5), "{asked}");
        }
        assert!(past.tracks[&runner].len() <= 6, "{:?}", past.tracks);
    }

    #[test]
    fn what_stands_is_forgotten() {
        let mut world = World::new();
        let runner = object(&mut world, "runner", at(0.0, 0.0));
        let mut past = run(&mut world, runner, 4.0);
        past.begin(23, 4.0);
        assert_eq!(past.tracks.len(), 1);
        past.begin(24, 4.0);
        assert!(past.tracks.is_empty(), "it has stood for all it knows");
        // Another server's count.
        let mut past = run(&mut world, runner, 4.0);
        past.begin(3, 4.0);
        assert!(past.tracks.is_empty());
    }

    #[test]
    fn what_is_under_an_object_goes_with_it_but_not_who_looks() {
        let mut world = World::new();
        let cart = object(&mut world, "cart", at(0.0, 0.0));
        let [crate_, rider, hat] = ["crate", "rider", "hat"].map(|name| {
            let place = at(1.0, 0.0);
            object(&mut world, name, place)
        });
        for (child, parent) in [(crate_, cart), (rider, cart), (hat, rider)] {
            world.reparent(child, Some(parent)).expect("no cycle");
        }
        let past = run(&mut world, cart, 15.0);
        look_back(&mut world, past, 15.0, vec![rider]);
        let found = moved(&world).expect("the cart moved");
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[&cart], found[&crate_]);
        look_ahead(&mut world);
    }

    /// A planet flies 1000 m in each moment. On it stand who shoots and a crate,
    /// and beside them somebody walks 1 m in each. So does one of another
    /// server, who is here where they were a moment ago.
    #[test]
    fn who_looks_from_a_planet_sees_it_where_it_is() {
        let mut world = World::new();
        let names = ["planet", "tree", "shooter", "crate", "walker", "guest"];
        let objects = names.map(|name| object(&mut world, name, at(0.0, 0.0)));
        let [planet, tree, shooter, crate_, walker, guest] = objects;
        world.reparent(tree, Some(planet)).expect("no cycle");
        let mut past = Past::default();
        let mut last = objects.map(|it| lies(&world, it, None));
        for moment in 1..=20 {
            let flown = 1000.0 * moment as f64;
            let walked = moment as f64;
            let places = [
                flown,
                0.0,
                flown,
                flown,
                flown + walked,
                flown + walked - 1.0,
            ];
            for (object, x) in objects.into_iter().zip(places) {
                put(&mut world, object, at(x, 0.0));
            }
            past.begin(moment, 15.0);
            for (object, last) in objects.into_iter().zip(&mut last) {
                if object == tree {
                    continue;
                }
                let ground = (object != planet).then_some(planet);
                let now = Lies::of(&world, object, ground, Some(*last)).expect("it is");
                past.stands_on(object, ground);
                if *last != now {
                    past.note(object, *last, now, u64::from(object == guest));
                }
                *last = now;
            }
        }
        assert!(!past.tracks.contains_key(&crate_), "it stood there");
        look_back(&mut world, past.clone(), 15.5, vec![shooter]);
        let found = moved(&world).expect("the walker moved").clone();
        look_ahead(&mut world);
        assert_eq!(found.len(), 2, "{found:?}");
        for walks in [walker, guest] {
            let then = found[&walks].then.position.x;
            assert!((then - 20_015.5).abs() < 1e-6, "{then}");
        }
        // From elsewhere the planet was where it was, and all on it with it.
        look_back(&mut world, past, 15.0, Vec::new());
        let found = moved(&world).expect("all moved").clone();
        look_ahead(&mut world);
        assert_eq!(found[&planet].then.position.x, 15_000.0);
        assert_eq!(found[&tree], found[&planet]);
        assert_eq!(found[&crate_].then.position.x, 15_000.0);
        assert!((found[&walker].then.position.x - 15_015.0).abs() < 1e-6);
        assert!((found[&guest].then.position.x - 15_015.0).abs() < 1e-6);
    }

    #[test]
    fn a_shift_goes_there_and_back() {
        let mut world = World::new();
        let door = object(&mut world, "door", at(10.0, 0.0));
        let now = Pose::of(&world, door).expect("it is");
        put(&mut world, door, at(2.0, 90.0));
        let then = Pose::of(&world, door).expect("it is");
        let shift = Shift { now, then };
        // Its handle, 1 m along x, was turned to -z.
        let handle = DVec3::new(11.0, 0.5, 0.0);
        let was = shift.point_then(handle);
        assert!((was - DVec3::new(2.0, 0.5, -1.0)).length() < 1e-6, "{was}");
        assert!((shift.point_now(was) - handle).length() < 1e-9);
    }
}
