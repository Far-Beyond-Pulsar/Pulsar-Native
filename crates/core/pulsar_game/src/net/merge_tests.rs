use std::io::Write;
use std::sync::Mutex;

use pulsar_scenedb::cells::{Budget, Fanout, Frame, Mirror, Parcel, Range, Viewer};

use super::super::grid::Grid;
use super::super::protocol::Call;
use super::super::{id_of, Lanes};
use super::*;
use crate::zones::links::{decode, encode};

const A: Zone = Zone(0);
const B: Zone = Zone(1);
const ANN: u32 = 5;
/// Ann, as the zones know her.
const HER: u32 = (1 << PLAYER_BITS) + ANN;

fn spawn(net: u32, id: &str, role: &str) -> ServerMessage {
    ServerMessage::Spawn {
        net,
        stable_id: id.to_owned(),
        name: String::new(),
        class: String::new(),
        copy_of: String::new(),
        role: role.to_owned(),
        values: 0,
        schema: 3,
    }
}

fn made(net: u32, id: &str) -> Made {
    Made {
        net,
        spawn: spawn(net, id, ""),
        everywhere: false,
    }
}

fn at(net: u32, x: i64) -> Placed {
    let lanes = Steps {
        position: [x, 0, 0],
        ..Steps::default()
    };
    Placed { net, lanes }
}

struct Test {
    merge: Merge,
    now: u64,
    slot: u64,
}

impl Test {
    /// Two zones, the first with the start, and ann.
    fn new() -> Self {
        Self::with(NetSettings::load())
    }

    fn with(settings: NetSettings) -> Self {
        let mut merge = Merge::new(1, &settings, [A, B].into_iter());
        for (zone, start) in [(A, true), (B, false)] {
            let level = Some("a.level".to_owned());
            merge.hear_zone(zone, ZoneSays::Begin { level, start }, 0);
        }
        let orders = merge.publish(0);
        let [Order::Level { tick, .. }] = &orders[..] else {
            panic!("the level begins");
        };
        merge.hear_player(Heard::Ready {
            player: ANN,
            since: Some(*tick),
            identity: "ann".into(),
        });
        assert_eq!(merge.take_says().len(), 2, "every zone knows her");
        let (now, slot) = (0, 0);
        Self { merge, now, slot }
    }

    fn hear(&mut self, zone: Zone, news: News) {
        let slot = self.slot;
        let says = ZoneSays::News {
            slot,
            news: Box::new(news),
        };
        self.merge.hear_zone(zone, says, self.now);
    }

    /// Both zones send at once, and one tick comes of it.
    fn send(&mut self, a: News, b: News) -> News {
        self.slot += 1;
        self.now += 50_000;
        self.hear(A, a);
        assert!(self.merge.publish(self.now).is_empty(), "the other is due");
        self.hear(B, b);
        self.published()
    }

    fn published(&mut self) -> News {
        self.publication().news
    }

    fn publication(&mut self) -> Publication {
        let mut orders = self.merge.publish(self.now);
        let Some(Order::Publish(publication)) = orders.pop() else {
            panic!("a tick");
        };
        *publication
    }
}

fn controls(net: u32, turn: u32) -> (u32, ServerMessage) {
    (HER, ServerMessage::Controls { net, turn })
}

/// She owns `net`.
fn hers(net: u32) -> (u32, ServerMessage) {
    (HER, ServerMessage::Owns { net, yours: true })
}

#[test]
fn an_object_keeps_its_number_from_zone_to_zone() {
    let mut test = Test::new();
    let a = News {
        made: vec![made(1, "ann"), made(2, "cart")],
        placed: vec![at(1, 5), at(2, 6)],
        mail: vec![hers(1), controls(1, 1)],
        ..News::default()
    };
    let b = News {
        made: vec![made(1, "tree")],
        ..News::default()
    };
    let news = test.send(a, b);
    let numbers: Vec<u32> = news.made.iter().map(|made| made.net).collect();
    assert_eq!(numbers, [1, 2, 3]);
    let yours = ServerMessage::Owns {
        net: 1,
        yours: true,
    };
    let first = ServerMessage::Controls { net: 1, turn: 1 };
    assert_eq!(news.mail, [(ANN, yours), (ANN, first)]);

    // She goes on in the other zone; the players hear nothing of it.
    let a = News {
        went: vec![1],
        ..News::default()
    };
    let b = News {
        made: vec![made(7, "ann")],
        placed: vec![at(7, 8)],
        mail: vec![hers(7), controls(7, 1)],
        views: vec![(HER, [1.0, 2.0, 3.0])],
        ..News::default()
    };
    let views = vec![(ANN, [1.0, 2.0, 3.0])];
    let expected = News {
        views,
        ..News::default()
    };
    assert_eq!(test.send(a, b), expected);

    // What she says goes where she is now.
    let asks = |turn| Heard::Asks {
        player: ANN,
        turn,
        first: 9,
        asks: Vec::new(),
    };
    let call = |net| Call {
        net,
        function: 0,
        args: Vec::new(),
    };
    test.merge.hear_player(asks(1));
    test.merge.hear_player(asks(2));
    let (player, call_here) = (ANN, call(1));
    test.merge.hear_player(Heard::Call {
        player,
        call: call_here,
    });
    let said = test.merge.take_says();
    let to_b = GatewaySays::Asks {
        player: HER,
        turn: 1,
        first: 9,
        asks: Vec::new(),
    };
    let called = GatewaySays::Call {
        player: HER,
        call: call(7),
    };
    assert_eq!(
        said,
        [(B, to_b), (B, called)],
        "and nothing of another turn"
    );

    // The first zone's last word of her is old.
    let a = News {
        gone: vec![1, 2],
        ..News::default()
    };
    let news = test.send(a, News::default());
    assert_eq!(news.gone, [2]);
    // She gets another character: that is a new turn.
    let b = News {
        made: vec![made(8, "other")],
        mail: vec![controls(8, 2)],
        ..News::default()
    };
    let news = test.send(News::default(), b);
    let second = ServerMessage::Controls { net: 4, turn: 2 };
    assert_eq!(news.mail, [(ANN, second)]);
}

#[test]
fn who_hears_a_player_is_said_by_the_zone_they_are_in() {
    let mut test = Test::new();
    let says = |net, reach| {
        let channel = "red".to_owned();
        let speaks = Speaks {
            net,
            reach,
            channel,
        };
        (HER, Some(speaks))
    };
    let a = News {
        made: vec![made(1, "cart"), made(2, "ann")],
        mail: vec![hers(2), controls(2, 1)],
        views: vec![(HER, [1.0, 2.0, 3.0])],
        speaks: vec![says(2, 20.0)],
        ..News::default()
    };
    let news = test.send(a, News::default());
    let (_, hers_here) = says(2, 20.0);
    assert_eq!(news.speaks, [(ANN, hers_here)]);

    // The copy across the edge has the component too, and no say.
    let b = News {
        speaks: vec![says(9, 5.0)],
        ..News::default()
    };
    assert_eq!(test.send(News::default(), b).speaks, []);

    let a = News {
        speaks: vec![(HER, None)],
        ..News::default()
    };
    assert_eq!(test.send(a, News::default()).speaks, [(ANN, None)]);
}

#[test]
fn a_zone_that_begins_again_has_what_it_had() {
    let mut test = Test::new();
    let whole = || News {
        made: vec![made(1, "tree"), made(2, "bush")],
        placed: vec![at(1, 5)],
        mail: vec![controls(1, 1)],
        ..News::default()
    };
    test.send(News::default(), whole());
    test.merge.lost(B);
    // The other one goes on without it.
    test.slot += 1;
    test.hear(A, News::default());
    let news = test.published();
    assert!(news.gone.is_empty());
    let level = Some("a.level".to_owned());
    let start = false;
    let begin = ZoneSays::Begin { level, start };
    test.merge.hear_zone(B, begin, test.now);
    let joined = GatewaySays::Joined {
        player: HER,
        identity: "ann".into(),
    };
    assert_eq!(test.merge.take_says(), [(B, joined)]);
    let mut after = whole();
    after.made.pop();
    let news = test.send(News::default(), after);
    assert!(news.made.is_empty() && news.gone.is_empty() && news.mail.is_empty());
    // What it does not have any more goes, once it had the time to say so.
    test.now += GRACE_US;
    let news = test.send(News::default(), News::default());
    assert_eq!(news.gone, [2]);
}

#[test]
fn a_zone_that_is_slow_does_not_hold_up_the_others() {
    let mut test = Test::new();
    let patience = NetSettings::load().send_interval_us / 2;
    test.slot += 1;
    test.hear(A, News::default());
    assert!(test.merge.publish(test.now + patience - 1).is_empty());
    assert_eq!(test.merge.publish(test.now + patience).len(), 1);
}

#[test]
fn the_world_has_one_game_state_and_destroyed_things_stay_so() {
    let mut test = Test::new();
    let state = |id| News {
        made: vec![Made {
            net: 1,
            spawn: spawn(1, id, GAME_STATE_ROLE),
            everywhere: true,
        }],
        ..News::default()
    };
    let news = test.send(state("a"), state("b"));
    assert_eq!(news.made.len(), 1);
    let door = made(2, "door");
    let b = News {
        made: vec![door],
        ..News::default()
    };
    test.send(News::default(), b);
    let destroyed = |id: &str| ZoneSays::Destroyed {
        stable_id: id.to_owned(),
    };
    test.merge.hear_zone(A, destroyed("door"), test.now);
    assert!(
        test.merge.publish(test.now).is_empty(),
        "another zone has it"
    );
    test.merge.hear_zone(A, destroyed("lamp"), test.now);
    test.merge.hear_zone(B, destroyed("lamp"), test.now);
    assert_eq!(test.merge.publish(test.now).len(), 1, "said once");
}

#[test]
fn what_a_player_says_goes_to_the_other_gateways_through_a_zone() {
    let mut test = Test::new();
    let her = |net| Speaks {
        net,
        reach: 20.0,
        channel: String::new(),
    };
    let a = News {
        made: vec![made(1, "cart"), made(2, "ann")],
        mail: vec![hers(2), controls(2, 1)],
        speaks: vec![(HER, Some(her(2)))],
        ..News::default()
    };
    let b = News::default;
    test.send(a.clone(), b());
    let says = |net| Speech {
        player: HER,
        speaks: her(net),
        at: Some([1.0, 2.0, 3.0]),
        packet: vec![7],
    };
    test.merge.hear_player(Heard::Speech(says(2)));
    assert_eq!(test.merge.take_says(), [], "there is no other gateway");

    for zone in [A, B] {
        test.merge.hear_zone(zone, ZoneSays::Others(true), test.now);
    }
    // Two within one step go together.
    test.merge.hear_player(Heard::Speech(says(2)));
    test.merge.hear_player(Heard::Speech(says(2)));
    let passed = vec![(A.0, says(2)), (A.0, says(2))];
    let said = GatewaySays::Speech(passed.clone());
    assert_eq!(test.merge.take_says(), [(A, said)]);
    // Her zone is gone; its number of her is still the one that counts.
    test.merge.lost(A);
    test.merge.hear_player(Heard::Speech(says(2)));
    let said = GatewaySays::Speech(vec![(A.0, says(2))]);
    assert_eq!(test.merge.take_says(), [(B, said)]);

    // The other gateway met other objects first.
    let mut other = Test::new();
    let trees = News {
        made: vec![made(1, "tree"), made(2, "stone")],
        ..News::default()
    };
    other.send(News::default(), trees);
    other.send(a, b());
    let hears = |other: &mut Test, speech| {
        other
            .merge
            .hear_zone(A, ZoneSays::Speech(speech), other.now);
        match &other.merge.publish(other.now)[..] {
            [Order::Speech(speech)] => speech.clone(),
            _ => panic!("it does not wait for a tick"),
        }
    };
    assert_eq!(hears(&mut other, passed), [says(4), says(4)]);
    let unknown = vec![(B.0, says(9))];
    assert_eq!(hears(&mut other, unknown), [says(0)]);
}

/// Metres from the Earth to the Sun.
const ASTRONOMICAL_UNIT: f64 = 1.496e11;

fn with_cells(cell_size: f64) -> NetSettings {
    NetSettings {
        position_step: 0.002,
        cell_size,
        ..NetSettings::load()
    }
}

fn lanes_at(position: [f64; 3]) -> Lanes {
    let [x, y, z] = position;
    [x, y, z, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
}

impl Test {
    /// Zone A has object 1 at `position`, and says so over the link. Returns
    /// the segments of the players' side.
    fn moves_to(&mut self, zone: &mut Grid, position: [f64; 3]) -> Frame {
        let set = zone.set(1, &mut None, &lanes_at(position));
        assert_eq!(set, Ok(()), "the zone's server says it");
        let news = News {
            placed: zone.publish().1,
            ..News::default()
        };
        self.slot += 1;
        self.now += 50_000;
        let says = ZoneSays::News {
            slot: self.slot,
            news: Box::new(news),
        };
        let says = decode(&encode(&says)).expect("a gateway reads it");
        self.merge.hear_zone(A, says, self.now);
        self.hear(B, News::default());
        self.publication().frame.expect("a gateway has segments")
    }
}

/// Where a player at `from` has object 1, given the frames that say something.
fn seen_from(
    from: [f64; 3],
    frames: impl IntoIterator<Item = Frame>,
    settings: &NetSettings,
) -> Option<[f64; 3]> {
    let layout = layout(settings.position_step, settings.cell_size);
    let range = Range {
        enter: 150.0,
        exit: 200.0,
        max_objects: usize::MAX,
    };
    let mut world = Fanout::new(&layout, range);
    let mut viewer = Viewer::new(from, ANN);
    let mut mirror = Mirror::new(&layout);
    world.begin(1, frames, [], []);
    viewer.select(&world);
    world.encode();
    let budget = Budget {
        bytes_per_s: 1 << 20,
        burst: 1 << 20,
        datagram: 1200,
        overhead: 0,
    };
    let second = 1_000_000;
    viewer.pack(&world, &budget, usize::MAX, second, |parcel| {
        if let Parcel::Datagram(bytes) = parcel {
            mirror.read(bytes, |_| {}, |_| {}).expect("whole");
        }
    });
    let numbers = mirror.find(id_of(1))?.state.numbers;
    Some([numbers[0], numbers[1], numbers[2]])
}

#[test]
fn a_thing_as_far_as_the_sun_is_where_its_zone_has_it() {
    // Smaller cells do not reach so far.
    let settings = with_cells(100.0);
    let mut test = Test::with(settings);
    let mut zone = Grid::told(schema(settings.position_step));
    let news = News {
        made: vec![made(1, "station")],
        ..News::default()
    };
    test.send(news, News::default());
    let place = [ASTRONOMICAL_UNIT, -ASTRONOMICAL_UNIT + 0.7, 12.3456];
    let frame = test.moves_to(&mut zone, place);
    let seen = seen_from(place, [frame], &settings).expect("the player has it");
    for axis in 0..3 {
        let off = (seen[axis] - place[axis]).abs();
        assert!(off <= 0.002, "{off} m off along axis {axis}");
    }
}

/// A log that a test reads.
#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<u8>>>);

impl Write for Lines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_thing_beyond_the_cells_of_a_gateway_is_named_once_and_not_moved() {
    let lines = Lines::default();
    let writer = lines.clone();
    let log = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let settings = with_cells(50.0);
    tracing::subscriber::with_default(log, || {
        let mut test = Test::with(settings);
        let mut zone = Grid::told(schema(settings.position_step));
        let news = News {
            made: vec![made(1, "station")],
            ..News::default()
        };
        test.send(news, News::default());
        let first = test.moves_to(&mut zone, [100.0, 0.0, 0.0]);
        assert!(!first.is_empty());
        for further in [0.0, 1.0, 2.0] {
            let far = [ASTRONOMICAL_UNIT + further, 0.0, 0.0];
            assert!(test.moves_to(&mut zone, far).is_empty(), "it stays");
        }
        // It is back in reach.
        let back = [110.0, 0.0, 0.0];
        let last = test.moves_to(&mut zone, back);
        let seen = seen_from(back, [first, last], &settings).expect("the player has it");
        assert!((seen[0] - back[0]).abs() <= 0.002);
    });
    let lines = String::from_utf8(lines.0.lock().unwrap().clone()).unwrap();
    let errors: Vec<_> = lines
        .lines()
        .filter(|line| line.contains("ERROR"))
        .collect();
    let [error] = &errors[..] else {
        panic!("one error, not {errors:?}");
    };
    assert!(error.contains("station"), "{error}");
}
