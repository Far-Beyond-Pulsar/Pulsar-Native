//! Frames with zones of their own.

use super::*;

const EARTH: Round = Round {
    middle: [0.0; 3],
    radius: 6_371_000.0,
};

/// A map in which `count` zones share a frame with `round` in it.
fn shared(count: usize, round: Option<Round>) -> Result<ZoneMap, MapError> {
    let names: Vec<String> = (0..count).map(|at| format!("\"z{at:02}\"")).collect();
    let zones: Vec<String> = names.iter().map(|name| format!("{name}: \"\"")).collect();
    let text = format!(
        r#"{{ "zones": {{ "space": "", {} }}, "ground": "space",
             "frames": {{ "p": {{ "share": [{}] }} }} }}"#,
        zones.join(", "),
        names.join(", ")
    );
    let map = ZoneMap::read(&text)?;
    map.settle(&|id| round.filter(|_| id == "p"))?;
    Ok(map)
}

fn cuts(map: &ZoneMap) -> &[tree::Division] {
    &map.frames[0].ground.get().unwrap().cuts
}

/// How many of places that are spread evenly over `round` each zone has.
fn spread(map: &ZoneMap, round: &Round) -> Vec<usize> {
    let (high, around) = (300, 240);
    let mut found = vec![0; map.zones().count()];
    // On a ball, layers of the same height have the same area.
    for layer in 0..high {
        let y = (2 * layer + 1) as f64 / high as f64 - 1.0;
        let wide = (1.0 - y * y).sqrt();
        for step in 0..around {
            let angle = (step as f64 + 0.5) / around as f64 * std::f64::consts::TAU;
            let way = [wide * angle.cos(), y, wide * angle.sin()];
            let place = from_fn(|axis| round.middle[axis] + way[axis] * round.radius);
            let zone = map.on(Ground::Frame(0), place).unwrap();
            assert_eq!(map.area_on(Ground::Frame(0), zone).distance(place), 0.0);
            found[usize::from(zone.0)] += 1;
        }
    }
    found
}

#[test]
fn something_round_is_divided_evenly_wherever_its_middle_is() {
    for middle in [[0.0; 3], [1000.0, -7300.0, 90.0]] {
        let round = Round { middle, ..EARTH };
        for count in 1..=share::most() {
            let map = shared(count, Some(round)).unwrap();
            for cut in cuts(&map) {
                let off = (cut.at - middle[cut.axis]).abs();
                assert!(off <= FARTHEST_CUT * round.radius && cut.at % GRID == 0.0);
            }
            assert_eq!(map.frames[0].flat_cuts(&round).count(), 0);
            let found = spread(&map, &round);
            // `space` comes first by name.
            assert_eq!(found[0], 0);
            let even = found.iter().sum::<usize>() as f64 / count as f64;
            for found in &found[1..] {
                let part = *found as f64 / even;
                assert!((part - 1.0).abs() < 0.04, "{count}: {found}");
            }
        }
    }
    assert_eq!(share::most(), 18);
}

/// Cuts are at the nearest multiple of 512 m, so something small is shared as
/// evenly as that allows, or not at all.
#[test]
fn something_small_is_shared_as_evenly_as_the_grid_allows() {
    let round = |radius, middle| Round { middle, radius };
    let slabs = |count, radius| -> Vec<f64> {
        let map = shared(count, Some(round(radius, [0.0; 3]))).unwrap();
        let cuts = cuts(&map).iter().filter(|cut| cut.axis == 1);
        let mut cuts: Vec<f64> = cuts.map(|cut| cut.at).collect();
        cuts.sort_by(f64::total_cmp);
        cuts
    };
    // Not at 512, where one zone would have 2.4 times what another has.
    assert_eq!(slabs(3, 3000.0), [-1024.0, 1024.0]);
    assert_eq!(slabs(3, 10_000.0), [-3584.0, 3584.0]);
    // 4608 is nearest to 4444, and too far from the middle.
    assert_eq!(slabs(9, 8000.0), [-4096.0, 2560.0, 4096.0]);

    let (mut even, mut refused) = (0, 0);
    for radius in [3000.0, 5000.0, 10_000.0] {
        for middle in [[0.0; 3], [250.0, 100.0, -200.0]] {
            for count in 2..=share::most() {
                let round = round(radius, middle);
                let map = match shared(count, Some(round)) {
                    Err(MapError::Frame { why, .. }) => {
                        let uneven = [MapError::Uneven(count), MapError::TooSmall(count)];
                        assert!(uneven.contains(&why), "{why}");
                        refused += 1;
                        continue;
                    }
                    map => map.unwrap(),
                };
                even += 1;
                let found = spread(&map, &round);
                let most = *found.iter().max().unwrap() as f64;
                let least = *found[1..].iter().min().unwrap() as f64;
                assert!(
                    most < 1.15 * MOST_UNEVEN * least,
                    "{radius} {count}: {found:?}"
                );
            }
        }
    }
    assert!(even > refused && refused > 0, "{even} {refused}");
}

#[test]
fn what_cannot_be_shared_is_refused() {
    let why = |count, round| match shared(count, round) {
        Err(MapError::Frame { frame, why }) if frame == "p" => *why,
        other => panic!("{other:?}"),
    };
    let of = |radius| Some(Round { radius, ..EARTH });
    assert_eq!(why(3, None), MapError::NotRound);
    assert_eq!(why(3, of(f64::NAN)), MapError::NotRound);
    assert_eq!(why(19, Some(EARTH)), MapError::Share(19));
    // Both cuts would be at 0.
    assert_eq!(why(3, of(700.0)), MapError::TooSmall(3));
    assert_eq!(why(4, of(100.0)), MapError::TooSmall(4));
    assert!(shared(1, of(100.0)).is_ok());
}

#[test]
fn a_frame_with_a_mistake_is_refused() {
    let read = |frame: &str| {
        let text = format!(
            r#"{{ "zones": {{ "a": "", "b": "" }}, "ground": "a",
                 "frames": {{ "earth": {frame} }} }}"#
        );
        ZoneMap::read(&text)
    };
    let why = |frame: &str| match read(frame) {
        Err(MapError::Frame { why, .. }) => *why,
        other => panic!("{other:?}"),
    };
    let unknown = MapError::Unknown("c".into());
    assert_eq!(why(r#"{ "share": ["b", "c"] }"#), unknown);
    assert_eq!(why(r#"{ "share": ["b"], "pose": "c" }"#), unknown);
    let twice = MapError::Twice("b".into());
    assert_eq!(why(r#"{ "share": ["b", "b"] }"#), twice);
    assert_eq!(why(r#"{ "share": [] }"#), MapError::Share(0));
    assert_eq!(why("{}"), MapError::GroundOrShare);
    let both = r#"{ "share": ["b"], "ground": "b" }"#;
    assert_eq!(why(both), MapError::GroundOrShare);
    let off = r#"{ "ground": { "y": 500, "below": "a", "above": "b" } }"#;
    assert_eq!(
        read(off).unwrap_err().to_string(),
        "`earth` in `frames`: a cut here is at a multiple of 512 m, not at 500"
    );
    let nowhere = Err(MapError::Nowhere("b".into()));
    assert_eq!(read(r#"{ "ground": "a" }"#), nowhere);
    let nothing_left = r#"{ "ground": { "y": 1024, "below":
        { "y": 1024, "below": "a", "above": "b" }, "above": "b" } }"#;
    assert_eq!(why(nothing_left), twice);

    // One who moves it and has nothing.
    let text = r#"{ "zones": { "a": "", "b": "" }, "ground": "a",
                    "frames": { "earth": { "pose": "b", "ground": "a" } } }"#;
    let only = ZoneMap::read(text).unwrap_err();
    let expected = "the zone `b` moves `earth` but has no ground of its own";
    assert_eq!(only.to_string(), expected);
    // Above 1024 there is nothing below 512.
    let text = r#"{ "zones": { "a": "", "b": "", "c": "" }, "ground": "a",
        "frames": { "earth": { "ground": { "y": 1024, "below": "a",
            "above": { "y": 512, "below": "b", "above": "c" } } } } }"#;
    let nothing = in_frame("earth", MapError::Empty("b".into()));
    assert_eq!(ZoneMap::read(text), Err(nothing));
    let twice = r#"{ "zones": { "a": "" }, "ground": "a",
        "frames": { "earth": { "ground": "a" }, "earth": { "ground": "a" } } }"#;
    let twice = ZoneMap::read(twice).unwrap_err().to_string();
    assert!(twice.contains("`earth` is in `frames` twice"), "{twice}");
}

#[test]
fn a_flat_cut_is_found() {
    let text = r#"{ "zones": { "a": "", "b": "", "c": "", "d": "" }, "ground": "a",
        "frames": { "p": { "ground": { "y": 5120, "below": "a", "above":
            { "x": -6144, "below": "b", "above":
                { "z": 10240, "below": "c", "above": "d" } } } } } }"#;
    let map = ZoneMap::read(text).unwrap();
    let mut round = Round {
        middle: [0.0; 3],
        radius: 10_000.0,
    };
    // The third is above all ground.
    let flat: Vec<_> = map.frames[0].flat_cuts(&round).collect();
    assert_eq!(flat, [('x', -6144.0)]);
    round.middle = [-1000.0, 0.0, 1000.0];
    let flat: Vec<_> = map.frames[0].flat_cuts(&round).collect();
    assert_eq!(flat, [('z', 10240.0)]);
}

/// The stores of a world hold what its servers agree on.
#[test]
fn servers_agree_on_frames() {
    const PLAIN: &str = r#""zones": { "a": "", "b": "" }, "ground": "a""#;
    let read = |frames: &str| {
        let text = format!(r#"{{ {PLAIN}, "frames": {{ {frames} }} }}"#);
        ZoneMap::read(&text).unwrap()
    };
    let shared = read(r#""earth": { "share": ["a", "b"] }"#);
    let identity = shared.identity();
    assert_eq!(identity, r#""a" {"earth":{"share":["a","b"]}}"#);
    shared.settle(&|_| Some(EARTH)).unwrap();
    assert_eq!(shared.identity(), identity, "whether or not it is settled");

    let cut = r#""earth": { "pose": "b",
        "ground": { "y": 0, "below": "a", "above": "b" } }"#;
    assert_eq!(
        read(cut).identity(),
        r#""a" {"earth":{"pose":"b","ground":{"y":0.0,"below":"a","above":"b"}}}"#
    );
    assert_eq!(read(cut).frames()[0].pose(), read(cut).named("b"));
    let whole = r#"{ "zones": { "a": "" }, "ground": "a" }"#;
    let empty = r#"{ "zones": { "a": "" }, "ground": "a", "frames": {} }"#;
    assert_eq!(ZoneMap::read(whole), ZoneMap::read(empty));
}
