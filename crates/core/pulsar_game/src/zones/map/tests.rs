use super::*;
use crate::zones::test_random::Random;

const THREE: &str = r#"{
    "zones": { "west": "a:1", "north": "b:1", "south": "b:2" },
    "ground": { "x": 0, "below": "west",
                "above": { "z": 500, "below": "north", "above": "south" } }
}"#;

fn at(map: &ZoneMap, x: f64, z: f64) -> &str {
    map.name(map.at([x, 7.0, z]))
}

#[test]
fn every_place_is_in_one_zone() {
    let map = ZoneMap::read(THREE).unwrap();
    assert_eq!(at(&map, -0.01, 900.0), "west");
    assert_eq!(at(&map, 0.0, 499.0), "north");
    assert_eq!(at(&map, 1e12, 500.0), "south");
    for x in -20..20 {
        for z in -20..20 {
            let place = [f64::from(x) * 100.0, 0.0, f64::from(z) * 100.0];
            let zone = map.at(place);
            assert_eq!(map.area(zone).distance(place), 0.0);
            let near = map.zones().filter(|z| map.area(*z).distance(place) == 0.0);
            assert!(near.count() <= 1 || place[0] == 0.0 || place[2] == 500.0);
        }
    }
    let west = map.area(map.named("west").unwrap());
    assert_eq!(west.distance([3.0, 0.0, 0.0]), 3.0);
    let south = map.area(map.named("south").unwrap());
    assert_eq!(south.distance([-3.0, 0.0, 496.0]), 5.0);
    assert_eq!(map.address(map.named("south").unwrap()), "b:2");
    // Which zones are near each other.
    assert_eq!(west.gap(&south), 0.0);
    let part = |least, greatest| Area {
        least,
        greatest,
        ..Area::EVERYWHERE
    };
    let here = part([0.0; 2], [10.0; 2]);
    let there = part([13.0, 14.0], [20.0, f64::INFINITY]);
    assert_eq!((here.gap(&there), there.gap(&here)), (5.0, 5.0));
    assert_eq!(map.border(), 50.0);
    let wide = THREE.replacen('{', r#"{ "border": 80,"#, 1);
    assert_eq!(ZoneMap::read(&wide).unwrap().border(), 80.0);
    let none = THREE.replacen('{', r#"{ "border": -1,"#, 1);
    assert_eq!(ZoneMap::read(&none), Err(MapError::Border));
}

#[test]
fn a_map_with_a_mistake_is_refused() {
    let read = |zones: &str, ground: &str| {
        ZoneMap::read(&format!(r#"{{"zones":{zones},"ground":{ground}}}"#)).unwrap_err()
    };
    let two = r#"{"a":"","b":""}"#;
    assert_eq!(read(two, r#""a""#), MapError::Nowhere("b".into()));
    let twice = r#"{"x":1,"below":"a","above":"a"}"#;
    assert_eq!(read(two, twice), MapError::Twice("a".into()));
    let unknown = r#"{"x":1,"below":"a","above":"c"}"#;
    assert_eq!(read(two, unknown), MapError::Unknown("c".into()));
    let both = r#"{"x":1,"z":1,"below":"a","above":"b"}"#;
    assert_eq!(read(two, both), MapError::Cut);
    assert_eq!(
        read(r#"{"a/b":""}"#, r#""a/b""#),
        MapError::Name("a/b".into())
    );
    assert!(matches!(read(two, "3"), MapError::Unreadable(_)));
}

#[test]
fn only_the_ground_is_what_servers_agree_on() {
    let map = ZoneMap::read(THREE).unwrap();
    let moved = ZoneMap::read(&THREE.replace("b:2", "c:2")).unwrap();
    assert_eq!(map.identity(), moved.identity());
    let other = ZoneMap::read(&THREE.replace("500", "501")).unwrap();
    assert_ne!(map.identity(), other.identity());
}

/// The ground of a map, and what it must give.
#[derive(Default)]
struct Drawn {
    /// As someone may write it.
    text: String,
    /// As servers agree on it.
    identity: String,
    /// Each zone's name, and its least and greatest along x, y and z.
    parts: Vec<(String, [f64; 3], [f64; 3])>,
    /// The axis and place of each cut.
    cuts: Vec<(usize, f64)>,
}

impl Drawn {
    /// Cut `least..greatest` across some of `axes`, at multiples of `step`. If
    /// that is [`GRID`], as in a frame, every zone has some.
    fn draw(
        &mut self,
        random: &mut Random,
        (axes, step): (&[usize], f64),
        (least, greatest): ([f64; 3], [f64; 3]),
        deeper: usize,
    ) {
        let axis = axes[random.below(axes.len())];
        let at = (random.below(4001) as f64 - 2000.0) * step;
        let outside = at <= least[axis] || at >= greatest[axis];
        if deeper == 0 || random.below(5) == 0 || (step == GRID && outside) {
            let name = format!("z{}", self.parts.len());
            self.text += &format!("\"{name}\"");
            self.identity += &format!("\"{name}\"");
            self.parts.push((name, least, greatest));
            return;
        }
        self.cuts.push((axis, at));
        let name = AXES[axis];
        self.text += &format!("{{ \"{name}\": {at}, \"below\": ");
        self.identity += &format!("{{\"{name}\":{at:?},\"below\":");
        let (mut below, mut above) = (greatest, least);
        below[axis] = below[axis].min(at);
        above[axis] = above[axis].max(at);
        self.draw(random, (axes, step), (least, below), deeper - 1);
        self.text += ", \"above\": ";
        self.identity += ",\"above\":";
        self.draw(random, (axes, step), (above, greatest), deeper - 1);
        self.text += " }";
        self.identity += "}";
    }

    fn new(random: &mut Random, axes: &[usize], step: f64) -> Self {
        let mut drawn = Self::default();
        let everywhere = ([f64::NEG_INFINITY; 3], [f64::INFINITY; 3]);
        drawn.draw(random, (axes, step), everywhere, 6);
        drawn
    }

    /// Of a map with all these zones.
    fn zones(&self) -> String {
        let zones = self
            .parts
            .iter()
            .map(|(name, ..)| format!("\"{name}\": \"\""));
        format!("{{ {} }}", zones.collect::<Vec<_>>().join(", "))
    }

    /// Somewhere, often just on a cut or just below it.
    fn place(&self, random: &mut Random, step: f64) -> [f64; 3] {
        let mut place = [0.0; 3].map(|_: f64| (random.below(4401) as f64 - 2200.0) * step);
        for _ in 0..random.below(4) {
            if let Some((axis, at)) = self.cuts.get(random.below(self.cuts.len().max(1))) {
                place[*axis] = [*at, at.next_down()][random.below(2)];
            }
        }
        place
    }

    /// Who has `place`: always one.
    fn has(&self, place: [f64; 3]) -> &str {
        let has = |(_, least, greatest): &&(String, [f64; 3], [f64; 3])| {
            (0..3).all(|axis| (least[axis]..greatest[axis]).contains(&place[axis]))
        };
        let has: Vec<_> = self.parts.iter().filter(has).collect();
        assert_eq!(has.len(), 1, "{place:?} in {}", self.text);
        &has[0].0
    }
}

fn bits(side: [f64; 2]) -> [u64; 2] {
    side.map(f64::to_bits)
}

/// The stores of a world hold the names, the numbers and the identity.
#[test]
fn a_map_without_frames_is_what_it_was() {
    let map = ZoneMap::read(THREE).unwrap();
    let identity =
        r#"{"x":0.0,"below":"west","above":{"z":500.0,"below":"north","above":"south"}}"#;
    assert_eq!(map.identity(), identity);
    let names: Vec<&str> = map.zones().map(|zone| map.name(zone)).collect();
    assert_eq!(names, ["north", "south", "west"]);
    let none = ZoneMap::read(&THREE.replacen('{', r#"{ "frames": {},"#, 1));
    assert_eq!(none.unwrap(), map);

    let mut random = Random(7);
    for _ in 0..300 {
        let drawn = Drawn::new(&mut random, &[0, 2], 0.25);
        let text = format!(
            r#"{{ "zones": {}, "ground": {} }}"#,
            drawn.zones(),
            drawn.text
        );
        let map = ZoneMap::read(&text).unwrap();
        assert_eq!(map.identity(), drawn.identity);
        let mut parts: Vec<_> = drawn.parts.iter().collect();
        parts.sort_by(|one, other| one.0.cmp(&other.0));
        assert_eq!(map.zones().count(), parts.len());

        let place = drawn.place(&mut random, 0.25);
        assert_eq!(map.name(map.at(place)), drawn.has(place));
        // As both were worked out when there were x and z only.
        let hypot = |far: &dyn Fn(usize) -> f64| far(0).max(0.0).hypot(far(2).max(0.0));
        for (zone, (name, least, greatest)) in map.zones().zip(&parts) {
            assert_eq!(map.name(zone), name);
            let area = map.area(zone);
            assert_eq!(bits(area.least), bits([least[0], least[2]]));
            assert_eq!(bits(area.greatest), bits([greatest[0], greatest[2]]));
            let far = hypot(&|axis| (least[axis] - place[axis]).max(place[axis] - greatest[axis]));
            assert_eq!(area.distance(place).to_bits(), far.to_bits());
            let (other, (_, from, to)) = (map.area(Zone(0)), parts[0]);
            let gap = hypot(&|axis| (from[axis] - greatest[axis]).max(least[axis] - to[axis]));
            assert_eq!(area.gap(&other).to_bits(), gap.to_bits());
        }
    }
}

#[test]
fn every_place_in_each_frame_is_in_one_zone() {
    let mut random = Random(11);
    for _ in 0..300 {
        let ground = Drawn::new(&mut random, &[0, 1, 2], 0.25);
        let mut planet = Drawn::new(&mut random, &[0, 1, 2], GRID);
        // They have the same names, so the longer list has all zones.
        let zones = if ground.parts.len() > planet.parts.len() {
            ground.zones()
        } else {
            planet.zones()
        };
        let text = format!(
            r#"{{ "zones": {zones}, "ground": {},
                 "frames": {{ "p": {{ "ground": {} }} }} }}"#,
            ground.text, planet.text
        );
        let map = ZoneMap::read_for(&text, &|_| None).unwrap();
        let [frame] = map.frames() else {
            panic!("one frame");
        };
        assert_eq!((frame.id.as_str(), frame.pose()), ("p", None));
        for _ in 0..50 {
            let place = ground.place(&mut random, 0.25);
            assert_eq!(map.name(map.at(place)), ground.has(place));
            assert_eq!(map.area(map.at(place)).distance(place), 0.0);
            let place = planet.place(&mut random, GRID);
            assert_eq!(map.name(frame.at(place)), planet.has(place));
            assert_eq!(frame.area(frame.at(place)).distance(place), 0.0);
        }
        for (name, least, greatest) in planet.parts.drain(..) {
            let area = frame.area(map.named(&name).unwrap());
            let sides = [0, 1, 2].map(|axis| (least[axis], greatest[axis]));
            assert_eq!(area.sides(), sides);
        }
    }
}

#[test]
fn a_cut_across_y_is_at_a_height() {
    let text = r#"{ "zones": { "up": "", "down": "" },
                    "ground": { "y": 100, "below": "down", "above": "up" } }"#;
    // It needs no frames, so servers play it.
    let map = ZoneMap::read(text).unwrap();
    assert_eq!(map.name(map.at([5.0, 100.0, 5.0])), "up");
    assert_eq!(map.name(map.at([5.0, 99.9, 5.0])), "down");
    let [down, up] = ["down", "up"].map(|name| map.area(map.named(name).unwrap()));
    assert_eq!(down.distance([5.0, 107.0, 5.0]), 7.0);
    assert_eq!((up.lowest, up.highest), (100.0, f64::INFINITY));
    assert_eq!(up.gap(&down), 0.0);
    let higher = Area {
        lowest: 130.0,
        ..up
    };
    assert_eq!((higher.gap(&down), down.gap(&higher)), (30.0, 30.0));
}

const EARTH: f64 = 6_371_000.0;

/// A map in which `count` zones share a planet.
fn shared(count: usize, radius: Option<f64>) -> Result<ZoneMap, MapError> {
    let names: Vec<String> = (0..count).map(|at| format!("\"z{at}\"")).collect();
    let zones: Vec<String> = names.iter().map(|name| format!("{name}: \"\"")).collect();
    let text = format!(
        r#"{{ "zones": {{ "space": "", {} }}, "ground": "space",
             "frames": {{ "p": {{ "share": [{}] }} }} }}"#,
        zones.join(", "),
        names.join(", ")
    );
    ZoneMap::read_for(&text, &|_| radius)
}

#[test]
fn a_shared_planet_is_divided_evenly() {
    let (high, around) = (450, 360);
    for count in 1..=share::most() {
        // Those need to know nothing of the planet.
        let radius = (![1, 2, 4, 8].contains(&count)).then_some(EARTH);
        let map = shared(count, radius).unwrap();
        let frame = &map.frames()[0];
        for cut in &frame.ground.cuts {
            assert!(cut.at.abs() <= FARTHEST_CUT * EARTH && cut.at % GRID == 0.0);
        }
        // On a ball, layers of the same height have the same area.
        let mut found = vec![0_usize; count + 1];
        for layer in 0..high {
            let y = (2 * layer + 1) as f64 / high as f64 - 1.0;
            let wide = (1.0 - y * y).sqrt();
            for step in 0..around {
                let angle = (step as f64 + 0.5) / around as f64 * std::f64::consts::TAU;
                let place = [wide * angle.cos(), y, wide * angle.sin()].map(|it| it * EARTH);
                found[usize::from(frame.at(place).0)] += 1;
            }
        }
        // `space` comes first by name.
        assert_eq!(found[0], 0);
        let even = (high * around) as f64 / count as f64;
        for found in &found[1..] {
            assert!(
                (*found as f64 / even - 1.0).abs() < 0.03,
                "{count}: {found}"
            );
        }
    }
    assert_eq!(share::most(), 18);
}

#[test]
fn a_planet_that_cannot_be_shared_is_refused() {
    let why = |count, radius| match shared(count, radius) {
        Err(MapError::Frame { frame, why }) if frame == "p" => *why,
        other => panic!("{other:?}"),
    };
    assert_eq!(why(3, None), MapError::NoRadius(3));
    assert_eq!(why(3, Some(f64::NAN)), MapError::NoRadius(3));
    assert_eq!(why(19, Some(EARTH)), MapError::Share(19));
    // Both cuts would be at 0.
    assert_eq!(why(3, Some(700.0)), MapError::TooSmall(3));
    // Also where the cuts do not go by the radius.
    for count in [2, 4, 8] {
        assert_eq!(why(count, Some(100.0)), MapError::TooSmall(count));
    }
    assert!(shared(1, Some(100.0)).is_ok());
}

/// Cuts are at the nearest multiple of 512 m, so a small planet is shared as
/// evenly as that allows, or not at all.
#[test]
fn a_small_planet_is_shared_as_evenly_as_the_grid_allows() {
    let cuts = |count, radius| -> Vec<f64> {
        let map = shared(count, Some(radius)).unwrap();
        let cuts = map.frames()[0].ground.cuts.iter();
        let mut cuts: Vec<f64> = cuts.filter(|cut| cut.axis == 1).map(|cut| cut.at).collect();
        cuts.sort_by(f64::total_cmp);
        cuts
    };
    // Not at 512, where one zone would have 2.4 times what another has.
    assert_eq!(cuts(3, 3000.0), [-1024.0, 1024.0]);
    assert_eq!(cuts(3, 5000.0), [-1536.0, 1536.0]);
    assert_eq!(cuts(3, 10_000.0), [-3584.0, 3584.0]);
    // 4608 is nearest to 4444, and too far from the middle.
    assert_eq!(cuts(9, 8000.0), [-4096.0, 2560.0, 4096.0]);
    let mut refused = Vec::new();
    for radius in [3000.0, 5000.0, 10_000.0] {
        for count in 2..=share::most() {
            let map = match shared(count, Some(radius)) {
                Err(MapError::Frame { why, .. }) => {
                    assert_eq!(*why, MapError::Uneven(count));
                    refused.push((radius, count));
                    continue;
                }
                map => map.unwrap(),
            };
            let frame = &map.frames()[0];
            for cut in &frame.ground.cuts {
                assert!(cut.at.abs() <= FARTHEST_CUT * radius && cut.at % GRID == 0.0);
            }
            // Of the ground's area: a slab's height, divided by its zones.
            let parts = map
                .zones()
                .filter(|zone| frame.ground.has(*zone))
                .map(|zone| {
                    let area = frame.area(zone);
                    let high = area.highest.min(radius) - area.lowest.max(-radius);
                    let halves = [area.least, area.greatest].concat();
                    let halves = halves.iter().filter(|edge| **edge == 0.0).count();
                    high / f64::from(1_u32 << halves)
                });
            let parts: Vec<f64> = parts.collect();
            assert_eq!(parts.len(), count);
            let sum: f64 = parts.iter().sum();
            assert!((sum - 2.0 * radius).abs() < 1e-6, "{count}: {parts:?}");
            let most = parts.iter().copied().fold(0.0, f64::max);
            assert!(parts.iter().all(|part| most <= MOST_UNEVEN * part));
        }
    }
    assert_eq!(refused, [(3000.0, 17), (5000.0, 15)]);
}

#[test]
fn a_frame_with_a_mistake_is_refused() {
    let read = |frame: &str| {
        let text = format!(
            r#"{{ "zones": {{ "a": "", "b": "" }}, "ground": "a",
                 "frames": {{ "earth": {frame} }} }}"#
        );
        ZoneMap::read_for(&text, &|_| None)
    };
    let why = |frame: &str| match read(frame) {
        Err(MapError::Frame { why, .. }) => *why,
        other => panic!("{other:?}"),
    };
    let unknown = MapError::Unknown("c".into());
    assert_eq!(why(r#"{ "share": ["b", "c"] }"#), unknown);
    assert_eq!(why(r#"{ "share": ["b"], "pose": "c" }"#), unknown);
    assert_eq!(
        why(r#"{ "share": ["b", "b"] }"#),
        MapError::Twice("b".into())
    );
    assert_eq!(why(r#"{ "share": [] }"#), MapError::Share(0));
    assert_eq!(why("{}"), MapError::GroundOrShare);
    let both = r#"{ "share": ["b"], "ground": "b" }"#;
    assert_eq!(why(both), MapError::GroundOrShare);
    let off = r#"{ "ground": { "y": 500, "below": "a", "above": "b" } }"#;
    assert_eq!(why(off), MapError::OffGrid("500".into()));
    assert_eq!(
        read(off).unwrap_err().to_string(),
        "`earth` in `frames`: a cut here is at a multiple of 512 m, not at 500"
    );
    assert_eq!(
        read(r#"{ "ground": "a" }"#),
        Err(MapError::Nowhere("b".into()))
    );
    // One who moves it and has nothing.
    let text = r#"{ "zones": { "a": "", "b": "" }, "ground": "a",
                    "frames": { "earth": { "pose": "b", "ground": "a" } } }"#;
    let only = ZoneMap::read_for(text, &|_| None).unwrap_err();
    assert_eq!(
        only.to_string(),
        "the zone `b` moves `earth` but has no ground of its own"
    );
    // Above 1024 there is nothing below 512.
    let ground = r#"{ "y": 1024, "below": "a",
        "above": { "y": 512, "below": "b", "above": "c" } }"#;
    let zones = r#""zones": { "a": "", "b": "", "c": "" }"#;
    let text = format!(
        r#"{{ {zones}, "ground": "a", "frames": {{ "earth": {{ "ground": {ground} }} }} }}"#
    );
    let nothing = MapError::Frame {
        frame: "earth".into(),
        why: Box::new(MapError::Empty("b".into())),
    };
    assert_eq!(ZoneMap::read_for(&text, &|_| None), Err(nothing));
    // In the level's ground that is as it was.
    let text = format!(r#"{{ {zones}, "ground": {ground} }}"#);
    assert!(ZoneMap::read(&text).is_ok());
    // One that is written twice.
    let twice = r#"{ "zones": { "a": "" }, "ground": "a",
        "frames": { "earth": { "ground": "a" }, "moon": { "ground": "a" },
                    "earth": { "ground": "a" } } }"#;
    let twice = ZoneMap::read(twice).unwrap_err().to_string();
    assert!(twice.contains("`earth` is in `frames` twice"), "{twice}");
    // What is wrong in a cut, and where.
    let wrong = r#"{ "ground": { "y": 0, "below": "a", "abvoe": "b" } }"#;
    let wrong = read(wrong).unwrap_err().to_string();
    assert!(
        wrong.contains("`abvoe`") && wrong.contains("line 2"),
        "{wrong}"
    );
}

#[test]
fn a_flat_cut_is_found() {
    let text = r#"{ "zones": { "a": "", "b": "", "c": "", "d": "" }, "ground": "a",
        "frames": { "p": { "ground": { "y": 5120, "below": "a", "above":
            { "x": -6144, "below": "b", "above":
                { "z": 10240, "below": "c", "above": "d" } } } } } }"#;
    // It is one that is allowed, and warned about.
    let map = ZoneMap::read_for(text, &|_| Some(10_000.0)).unwrap();
    let flat: Vec<_> = map.frames()[0].flat_cuts(10_000.0).collect();
    // The third is above all ground.
    assert_eq!(flat, [('x', -6144.0)]);
}

#[test]
fn servers_refuse_frames_and_agree_on_them() {
    let text = |frames: &str| THREE.replacen('{', &format!(r#"{{ "frames": {frames},"#), 1);
    let halves = text(r#"{ "earth": { "share": ["west", "north"] } }"#);
    let refused = MapError::NotYet("earth".into());
    assert_eq!(ZoneMap::read(&halves), Err(refused));
    // A radius would not make it better.
    let three = text(r#"{ "earth": { "share": ["west", "north", "south"] } }"#);
    assert_eq!(ZoneMap::read(&three), Err(MapError::NotYet("earth".into())));

    let read = |text: &str| ZoneMap::read_for(text, &|_| None).unwrap();
    let plain = ZoneMap::read(THREE).unwrap();
    assert!(read(&halves).identity().starts_with(&plain.identity()));
    assert_ne!(read(&halves).identity(), plain.identity());
    // The two ways to write it are the same division.
    let ground = r#"{ "earth": { "ground": { "y": 0, "below": "west", "above": "north" } } }"#;
    assert_eq!(read(&text(ground)).identity(), read(&halves).identity());
    let led = text(r#"{ "earth": { "pose": "south", "share": ["west", "north"] } }"#);
    let led = read(&led);
    assert_eq!(led.frames()[0].pose(), led.named("south"));
    assert_ne!(led.identity(), read(&halves).identity());
    let other = read(&halves.replace("earth", "moon"));
    assert_ne!(other.identity(), read(&halves).identity());
}
