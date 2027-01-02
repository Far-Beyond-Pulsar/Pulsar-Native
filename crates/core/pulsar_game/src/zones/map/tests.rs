use super::*;
use crate::zones::test_random::Random;
use std::fmt::Write as _;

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
    let part = |least, greatest| Area { least, greatest };
    let here = part([0.0; 3], [10.0; 3]);
    let there = part([13.0, 0.0, 14.0], [20.0, 10.0, f64::INFINITY]);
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
    /// Cut `least..greatest` across some of `axes`.
    fn draw(
        &mut self,
        random: &mut Random,
        axes: &[usize],
        (least, greatest): ([f64; 3], [f64; 3]),
        deeper: usize,
    ) {
        let axis = axes[random.below(axes.len())];
        let at = (random.below(4001) as f64 - 2000.0) * 0.25;
        if deeper == 0 || random.below(5) == 0 {
            let name = format!("z{}", self.parts.len());
            let _ = write!(self.text, "\"{name}\"");
            let _ = write!(self.identity, "\"{name}\"");
            self.parts.push((name, least, greatest));
            return;
        }
        self.cuts.push((axis, at));
        let name = ["x", "y", "z"][axis];
        let _ = write!(self.text, "{{ \"{name}\": {at}, \"below\": ");
        let _ = write!(self.identity, "{{\"{name}\":{at:?},\"below\":");
        let (mut below, mut above) = (greatest, least);
        below[axis] = below[axis].min(at);
        above[axis] = above[axis].max(at);
        self.draw(random, axes, (least, below), deeper - 1);
        self.text += ", \"above\": ";
        self.identity += ",\"above\":";
        self.draw(random, axes, (above, greatest), deeper - 1);
        self.text += " }";
        self.identity += "}";
    }

    fn new(random: &mut Random, axes: &[usize]) -> Self {
        let mut drawn = Self::default();
        let everywhere = ([f64::NEG_INFINITY; 3], [f64::INFINITY; 3]);
        drawn.draw(random, axes, everywhere, 6);
        drawn
    }

    fn map(&self) -> ZoneMap {
        let zones = self.parts.iter();
        let zones: Vec<_> = zones
            .map(|(name, ..)| format!("\"{name}\": \"\""))
            .collect();
        let (zones, ground) = (zones.join(", "), &self.text);
        let text = format!(r#"{{ "zones": {{ {zones} }}, "ground": {ground} }}"#);
        ZoneMap::read(&text).unwrap()
    }

    /// Somewhere, often just on a cut or just below it.
    fn place(&self, random: &mut Random) -> [f64; 3] {
        let mut place = [0.0; 3].map(|_: f64| (random.below(4401) as f64 - 2200.0) * 0.25);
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

/// The stores of a world hold the names, the numbers and the identity.
#[test]
fn a_map_without_heights_is_what_it_was() {
    let map = ZoneMap::read(THREE).unwrap();
    let identity =
        r#"{"x":0.0,"below":"west","above":{"z":500.0,"below":"north","above":"south"}}"#;
    assert_eq!(map.identity(), identity);
    let names: Vec<&str> = map.zones().map(|zone| map.name(zone)).collect();
    assert_eq!(names, ["north", "south", "west"]);

    let mut random = Random(7);
    for _ in 0..300 {
        let drawn = Drawn::new(&mut random, &[0, 2]);
        let map = drawn.map();
        assert_eq!(map.identity(), drawn.identity);
        let place = drawn.place(&mut random);
        // As both were worked out when there were x and z only.
        let hypot = |far: &dyn Fn(usize) -> f64| far(0).max(0.0).hypot(far(2).max(0.0));
        let (_, from, to) = drawn.parts.iter().find(|part| part.0 == "z0").unwrap();
        let first = map.area(map.named("z0").unwrap());
        for (name, least, greatest) in &drawn.parts {
            let area = map.area(map.named(name).unwrap());
            let far = hypot(&|axis| (least[axis] - place[axis]).max(place[axis] - greatest[axis]));
            assert_eq!(area.distance(place).to_bits(), far.to_bits());
            let gap = hypot(&|axis| (from[axis] - greatest[axis]).max(least[axis] - to[axis]));
            assert_eq!(area.gap(&first).to_bits(), gap.to_bits());
        }
    }
}

#[test]
fn every_place_and_height_is_in_one_zone() {
    let mut random = Random(11);
    for _ in 0..300 {
        let drawn = Drawn::new(&mut random, &[0, 1, 2]);
        let map = drawn.map();
        assert_eq!(map.identity(), drawn.identity);
        for (name, least, greatest) in &drawn.parts {
            let area = map.area(map.named(name).unwrap());
            assert_eq!((area.least, area.greatest), (*least, *greatest));
        }
        for _ in 0..50 {
            let place = drawn.place(&mut random);
            assert_eq!(map.name(map.at(place)), drawn.has(place));
            assert_eq!(map.area(map.at(place)).distance(place), 0.0);
        }
    }
}

#[test]
fn a_cut_across_y_is_at_a_height() {
    let text = r#"{ "zones": { "up": "", "down": "" },
                    "ground": { "y": 100, "below": "down", "above": "up" } }"#;
    let map = ZoneMap::read(text).unwrap();
    assert_eq!(map.name(map.at([5.0, 100.0, 5.0])), "up");
    assert_eq!(map.name(map.at([5.0, 99.9, 5.0])), "down");
    let [down, up] = ["down", "up"].map(|name| map.area(map.named(name).unwrap()));
    assert_eq!(down.distance([5.0, 107.0, 5.0]), 7.0);
    assert_eq!(up.gap(&down), 0.0);
    let (_, higher) = up.cut(1, 130.0);
    assert_eq!((higher.gap(&down), down.gap(&higher)), (30.0, 30.0));
}

#[test]
fn a_mistake_in_a_cut_is_told_with_its_place() {
    let wrong = "{ \"zones\": { \"a\": \"\" },\n\"ground\": { \"y\": 0, \"abvoe\": \"a\" } }";
    let wrong = ZoneMap::read(wrong).unwrap_err().to_string();
    assert!(
        wrong.contains("`abvoe`") && wrong.contains("line 2"),
        "{wrong}"
    );
    let ground = (0..=DEEPEST).fold(r#""a""#.to_owned(), |ground, at| {
        format!(r#"{{ "y": {at}, "below": {ground}, "above": "b{at}" }}"#)
    });
    let zones = (0..=DEEPEST).map(|at| format!(r#""b{at}": "", "#));
    let zones: String = zones.collect();
    let text = format!(r#"{{ "zones": {{ {zones} "a": "" }}, "ground": {ground} }}"#);
    assert_eq!(ZoneMap::read(&text), Err(MapError::Deep));
}
