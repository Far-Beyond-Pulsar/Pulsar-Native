use pulsar_scenedb::cells::{Budget, Fanout, Frame, Mirror, Parcel, Range, Viewer};

use super::super::frames::{NAME, POSE, TIME};
use super::super::grid::tests::errors_of;
use super::super::grid::Grid;
use super::super::on::On;
use super::super::orders::Steps;
use super::super::protocol::Call;
use super::super::states;
use super::super::{id_of, Lanes};
use super::*;
use crate::zones::links::{decode, encode};
use engine_backend::scene::level_streaming::layers::LayerState;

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
    let lanes = Some(Steps {
        position: [x, 0, 0],
        ..Steps::default()
    });
    Placed { net, on: 0, lanes }
}

/// At `x` on what has the key `on`.
fn stands(on: u64, x: f64) -> Spot {
    let at = [x, 0.0, 0.0];
    Spot { on, at }
}

struct Test {
    merge: Merge,
    now: u64,
    slot: u64,
    /// The next zone to be heard says this with its news.
    frames: Moves,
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
            merge.hear_zone(
                zone,
                ZoneSays::Begin {
                    level,
                    hash: None,
                    start,
                },
                0,
            );
        }
        assert_eq!(merge.take_says().len(), 2, "it asks each for its logs");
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
        Self {
            merge,
            now: 0,
            slot: 0,
            frames: Moves::default(),
        }
    }

    fn hear(&mut self, zone: Zone, news: News) {
        let slot = self.slot;
        let says = ZoneSays::News {
            slot,
            frames: std::mem::take(&mut self.frames),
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
        views: vec![(HER, stands(0, 1.0))],
        ..News::default()
    };
    let views = vec![(ANN, stands(0, 1.0))];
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
        seen: None,
    };
    test.merge.hear_player(asks(1));
    test.merge.hear_player(asks(2));
    let (player, call_here) = (ANN, call(1));
    test.merge.hear_player(Heard::Call {
        player,
        call: call_here,
    });
    // Of what she steers, one is there and one is in the other zone.
    let steered = |nets: &[u32]| {
        let one = |net: &u32| Steered {
            net: *net,
            asks: vec![5],
        };
        nets.iter().map(one).collect::<Vec<_>>()
    };
    test.merge.hear_player(Heard::Steers {
        player: ANN,
        number: 3,
        steered: steered(&[1, 2, 99]),
    });
    let steers = |net| GatewaySays::Steers {
        player: HER,
        number: 3,
        steered: steered(&[net]),
    };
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
        [(B, to_b), (B, called), (A, steers(2)), (B, steers(7))],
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
        views: vec![(HER, stands(0, 1.0))],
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
    let begin = ZoneSays::Begin {
        level,
        hash: None,
        start,
    };
    test.merge.hear_zone(B, begin, test.now);
    let joined = GatewaySays::Joined {
        player: HER,
        identity: "ann".into(),
    };
    let logs = GatewaySays::Log(crate::logs::rules::Says::Hello);
    assert_eq!(test.merge.take_says(), [(B, joined), (B, logs)]);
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
fn a_player_whose_zone_comes_back_without_their_character_has_none() {
    let mut test = Test::new();
    let with_her = |net| News {
        made: vec![made(net, "ann")],
        placed: vec![at(net, 5)],
        mail: vec![controls(net, 1)],
        views: vec![(HER, stands(0, 1.0))],
        ..News::default()
    };
    test.send(with_her(1), News::default());
    test.merge.lost(A);
    let (level, start) = (Some("a.level".to_owned()), true);
    let begin = ZoneSays::Begin {
        level,
        hash: None,
        start,
    };
    test.merge.hear_zone(A, begin, test.now);
    let news = test.send(News::default(), News::default());
    assert!(news.gone.is_empty() && news.mail.is_empty(), "it has time");

    test.now += GRACE_US;
    let news = test.send(News::default(), News::default());
    assert_eq!(news.gone, [1]);
    let nothing = ServerMessage::Controls { net: 0, turn: 2 };
    assert_eq!(news.mail, [(ANN, nothing)]);
    assert!(news.views.is_empty(), "she looks from nowhere");
    let news = test.send(News::default(), News::default());
    assert!(news.mail.is_empty(), "said once");

    // The zone counts her turns anew.
    let news = test.send(with_her(4), News::default());
    let another = ServerMessage::Controls { net: 2, turn: 3 };
    assert_eq!(news.mail, [(ANN, another)]);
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

/// What a zone says of the layer `east`, with the objects that are back.
fn east(state: LayerState, unloads: u32, back: &[&str], elsewhere: &[&str]) -> ZoneSays {
    let names = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect();
    ZoneSays::Layer {
        layer: "east".into(),
        to: LayerSetting { state, unloads },
        objects: Unloaded {
            back: names(back),
            elsewhere: names(elsewhere),
        },
    }
}

/// Of each of `orders`, whether the layer was unloaded, and which objects are
/// back and are not.
fn unloaded(orders: Vec<Order>) -> Vec<(bool, Vec<String>, Vec<String>)> {
    let layers = orders.into_iter().map(|order| match order {
        Order::Layer {
            is_unloaded,
            objects,
            ..
        } => (is_unloaded, objects.back, objects.elsewhere),
        _ => panic!("only layers"),
    });
    layers.collect()
}

/// Each zone says that a layer was unloaded, and players hear it once. What had
/// been destroyed in it can be destroyed again.
#[test]
fn a_layer_is_unloaded_once() {
    let mut test = Test::new();
    let destroyed = || ZoneSays::Destroyed {
        stable_id: "lamp".into(),
    };
    test.merge.hear_zone(A, destroyed(), test.now);
    assert_eq!(test.merge.publish(test.now).len(), 1);
    let (now, merge) = (test.now, &mut test.merge);
    for zone in [A, B] {
        merge.hear_zone(zone, east(LayerState::On, 1, &["lamp"], &[]), now);
    }
    let lamp = vec!["lamp".to_owned()];
    assert_eq!(unloaded(merge.publish(now)), [(true, lamp, vec![])]);
    // Turned off, it is not unloaded again.
    for zone in [A, B] {
        merge.hear_zone(zone, east(LayerState::Off, 1, &[], &[]), now);
    }
    assert_eq!(unloaded(merge.publish(now)), [(false, vec![], vec![])]);
    merge.hear_zone(A, destroyed(), now);
    assert_eq!(merge.publish(now).len(), 1, "it was back");
}

/// Each zone knows only which of its own objects are back, and the one that says
/// it last is heard too. What ended in another zone than it began in is not back.
#[test]
fn every_zone_says_what_is_back_with_a_layer() {
    let mut test = Test::new();
    let (now, merge) = (test.now, &mut test.merge);
    for (zone, id) in [(A, "lamp"), (B, "door"), (B, "cart")] {
        let stable_id = id.to_owned();
        merge.hear_zone(zone, ZoneSays::Destroyed { stable_id }, now);
    }
    assert_eq!(merge.publish(now).len(), 3);
    // The other zone still has the ship.
    let gone = ["cart", "ship"];
    merge.hear_zone(B, east(LayerState::On, 1, &["door"], &[]), now);
    merge.hear_zone(A, east(LayerState::On, 1, &["lamp"], &gone), now);
    let names = |id: &str| vec![id.to_owned()];
    let expected = [
        (true, names("door"), vec![]),
        (false, names("lamp"), names("cart")),
    ];
    assert_eq!(unloaded(merge.publish(now)), expected);
}

/// The link to a zone is lost while a layer is unloaded. The players hear of it
/// when the zone is back, and what was destroyed since is destroyed; whether or
/// not anyone had set the layer before.
#[test]
fn an_unload_is_not_missed_while_a_zone_is_away() {
    for known in [false, true] {
        let mut test = Test::new();
        let (now, merge) = (test.now, &mut test.merge);
        if known {
            merge.hear_zone(A, east(LayerState::Off, 0, &[], &[]), now);
        }
        let destroyed = |id: &str| ZoneSays::Destroyed {
            stable_id: id.to_owned(),
        };
        for id in ["lamp", "door"] {
            merge.hear_zone(A, destroyed(id), now);
        }
        merge.publish(now);

        merge.lost(A);
        let begin = ZoneSays::Begin {
            level: Some("a.level".to_owned()),
            hash: None,
            start: true,
        };
        let back = east(LayerState::On, 1, &["door", "lamp"], &[]);
        for says in [begin, back, destroyed("door")] {
            merge.hear_zone(A, says, now);
        }
        let mut orders = merge.publish(now);
        let Some(Order::Destroyed { stable_id }) = orders.pop() else {
            panic!("the door was destroyed again");
        };
        assert_eq!(stable_id, "door");
        let both = vec!["door".to_owned(), "lamp".to_owned()];
        assert_eq!(unloaded(orders), [(true, both, vec![])]);
        // One that hears the same from the other zone does nothing more.
        merge.hear_zone(B, east(LayerState::On, 1, &[], &[]), now);
        assert_eq!(merge.publish(now).len(), 0);
    }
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
        // What cannot be sent is seen in what is said.
        let _ = zone.set(1, Default::default(), &mut None, &lanes_at(position));
        let news = News {
            placed: zone.publish().1,
            ..News::default()
        };
        self.slot += 1;
        self.now += 50_000;
        let says = ZoneSays::News {
            slot: self.slot,
            frames: Moves::default(),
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

#[test]
fn a_thing_out_of_reach_leaves_and_comes_back() {
    // Beyond the cells of a gateway, and beyond what a zone's server says.
    for (far, errors) in [(ASTRONOMICAL_UNIT, 1), (1e13, 0)] {
        let logged = errors_of(|| {
            let settings = with_cells(50.0);
            let mut test = Test::with(settings);
            let mut zone = Grid::told(schema(settings.position_step));
            let news = News {
                made: vec![made(1, "station")],
                ..News::default()
            };
            test.send(news, News::default());
            let near = [100.0, 0.0, 0.0];
            let mut frames = vec![test.moves_to(&mut zone, near)];
            let nowhere = test.moves_to(&mut zone, [f64::NAN, 0.0, 0.0]);
            assert!(nowhere.is_empty(), "it stays where it was");
            frames.push(test.moves_to(&mut zone, [far, 0.0, 0.0]));
            assert!(!frames[1].is_empty(), "it leaves");
            for further in [1.0, 2.0] {
                let frame = test.moves_to(&mut zone, [far + further, 0.0, 0.0]);
                assert!(frame.is_empty(), "it is away");
            }
            let back = [110.0, 0.0, 0.0];
            let returns = test.moves_to(&mut zone, back);
            let seen = seen_from(back, [returns], &settings).expect("the player has it");
            assert!((seen[0] - back[0]).abs() <= 0.002);
            assert_eq!(seen_from(near, frames, &settings), None);
        });
        assert_eq!(logged.len(), errors, "{logged:?}");
        assert!(logged.iter().all(|line| line.contains("station")));
    }
}

#[test]
fn a_gateway_that_was_cut_off_hears_that_a_thing_left() {
    let mut test = Test::with(with_cells(50.0));
    let whole = |placed| News {
        made: vec![made(1, "station")],
        placed: vec![placed],
        ..News::default()
    };
    test.send(whole(at(1, 5)), News::default());
    test.merge.lost(A);
    let (level, start) = (Some("a.level".to_owned()), true);
    test.merge.hear_zone(
        A,
        ZoneSays::Begin {
            level,
            hash: None,
            start,
        },
        test.now,
    );
    let nowhere = Placed {
        net: 1,
        on: 0,
        lanes: None,
    };
    test.slot += 1;
    test.hear(A, whole(nowhere));
    test.hear(B, News::default());
    let frame = test.publication().frame.expect("a gateway has segments");
    assert_eq!(frame.closed.len(), 1, "no player has it any more");
}

/// What is the same in every zone: players hear it from each, in the order the
/// zones said it.
#[test]
fn what_is_the_same_everywhere_is_told_by_every_zone() {
    let mut test = Test::new();
    let said = |byte: u8| {
        let piece = states::Piece {
            state: "sky".into(),
            key: 7,
            bytes: vec![byte],
        };
        News {
            states: states::News {
                anew: byte == 1,
                pieces: vec![(piece, None)],
            },
            ..News::default()
        }
    };
    let told = test.send(said(1), said(2)).states;
    // One zone that begins again takes nothing back of what the others said.
    assert!(!told.anew);
    let bytes: Vec<u8> = told
        .pieces
        .into_iter()
        .flat_map(|(it, _)| it.bytes)
        .collect();
    assert_eq!(bytes, [1, 2]);
}

/// Her machine counts the ticks of this gateway, and the zones their slots.
#[test]
fn a_zone_hears_which_of_its_moments_a_player_saw() {
    let mut test = Test::new();
    // One slot was left out before the last tick.
    for slot in [100, 101, 103] {
        test.slot = slot - 1;
        test.send(News::default(), News::default());
    }
    let newest = f64::from(test.merge.tick);
    let slot = |seen: f64| test.merge.slot_of(A, seen);
    assert_eq!(slot(newest), Some(103.0));
    assert_eq!(slot(newest - 0.5), Some(102.0));
    assert_eq!(slot(newest - 1.75), Some(100.25));
    assert_eq!(slot(newest + 9.0), Some(103.0));
    assert_eq!(slot(-1e300), Some(100.0));
    assert_eq!(slot(f64::NAN), None);
}

/// What a zone says of the planet that it calls `number`, `x` metres from the
/// middle of the level at `time`: its name if it is `new`, its pose, the time,
/// and where it is.
fn planet(number: u32, x: f64, time: u8, new: bool) -> (Vec<Said>, Moves) {
    let said = |net, field, bytes: Vec<u8>| Said {
        net,
        field,
        to: To::Everyone,
        bytes,
    };
    let mut values = vec![said(99, TIME, vec![time])];
    if new {
        values.push(said(number, NAME, b"earth".into()));
        values.push(said(number, POSE, vec![7, time]));
    }
    let on = On::Ground(number).key().0;
    let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let anchor = [[x, 0.0, 0.0], axes[0], axes[1], axes[2]];
    let moved = vec![(on, Some(anchor))];
    let ended = Vec::new();
    (values, Moves { moved, ended })
}

/// Two servers have a planet, by numbers of their own and at times of their own.
/// Players get one, and who walks on it goes from one to the other there.
#[test]
fn a_planet_of_many_zones_is_one_for_the_players() {
    let mut test = Test::new();
    let on = |number: u32| On::Ground(number).key().0;
    let walks = |net: u32, number: u32, x: i64| Placed {
        on: on(number),
        ..at(net, x)
    };
    let send = |test: &mut Test, a: (News, Moves), b: (News, Moves)| {
        test.slot += 1;
        test.now += 50_000;
        for (zone, (news, frames)) in [(A, a), (B, b)] {
            test.frames = frames;
            test.hear(zone, news);
        }
        test.publication()
    };
    let (values, frames) = planet(30, 1000.0, 1, true);
    let her = News {
        made: vec![made(1, "ann")],
        placed: vec![walks(1, 30, 5)],
        mail: vec![hers(1), controls(1, 1)],
        views: vec![(HER, stands(on(30), 5.0))],
        values,
        ..News::default()
    };
    let (values, theirs) = planet(40, 1500.0, 2, true);
    let there = News {
        values,
        ..News::default()
    };
    let first = send(&mut test, (her, frames), (there, theirs));
    let fields = |news: &News| {
        let said = news.values.iter().map(|said| (said.net, said.field));
        said.collect::<Vec<_>>()
    };
    let [(earth, NAME), (posed, POSE), (clock, TIME)] = fields(&first.news)[..] else {
        panic!("one name, one pose and one time: {:?}", first.news.values);
    };
    assert_eq!(earth, posed);
    assert_eq!(first.news.values[1].bytes, [7, 1], "by the first zone");
    assert_eq!(first.news.values[2].bytes, [1], "by the same");
    let here = On::Ground(earth).key();
    let places = |publication: &Publication| {
        let moved = publication.frames.moved.iter();
        let moved = moved.map(|(key, at)| (*key, at.map(|at| at.origin[0])));
        moved.collect::<Vec<_>>()
    };
    assert_eq!(places(&first), [(here, Some(1000.0))]);
    assert_eq!(first.news.views, [(ANN, stands(here.0, 5.0))]);
    let segments = first.frame.expect("a gateway has segments");
    assert!(segments.parts.iter().all(|part| part.frame == here));
    assert_eq!(segments.parts.len(), 1);

    // She walks on in the other zone, which has the planet further on.
    let (values, frames) = planet(30, 2000.0, 3, false);
    let left = News {
        went: vec![1],
        values,
        ..News::default()
    };
    let (values, theirs) = planet(40, 2500.0, 4, false);
    let came = News {
        made: vec![made(7, "ann")],
        placed: vec![walks(7, 40, 6)],
        mail: vec![hers(7), controls(7, 1)],
        views: vec![(HER, stands(on(40), 6.0))],
        values,
        ..News::default()
    };
    let second = send(&mut test, (left, frames), (came, theirs));
    assert_eq!(fields(&second.news), [(clock, TIME)]);
    assert_eq!(places(&second), [(here, Some(2000.0))]);
    assert_eq!(second.news.views, [(ANN, stands(here.0, 6.0))]);
    assert!(second.news.made.is_empty() && second.news.gone.is_empty());
    // A voice comes from where she is by now.
    let spot = test.merge.objects[&test.merge.ids["ann"]]
        .spot
        .expect("she is somewhere");
    let heard = test.merge.grounds.in_world(spot).expect("on the planet");
    let step = test.merge.schema.dequantise(0, 6);
    assert_eq!(heard, [2000.0 + step, 0.0, 0.0]);

    // The first zone is gone. The other says where the planet is.
    test.merge.lost(A);
    test.slot += 1;
    test.now += 50_000;
    let (values, frames) = planet(40, 3500.0, 5, false);
    test.frames = frames;
    test.hear(
        B,
        News {
            values,
            ..News::default()
        },
    );
    let third = test.publication();
    assert_eq!(fields(&third.news), [(earth, POSE), (clock, TIME)]);
    assert_eq!(places(&third), [(here, Some(3500.0))]);

    // No zone has it any more: it stays for a while, as objects do.
    test.merge.set_zones(&HashSet::from([B]), test.now);
    let ended = Moves {
        moved: vec![(on(40), None)],
        ended: vec![40],
    };
    let empty = |test: &mut Test, frames: Moves| {
        test.slot += 1;
        test.now += 50_000;
        test.frames = frames;
        test.hear(B, News::default());
        test.publication()
    };
    assert_eq!(places(&empty(&mut test, ended)), []);
    test.now += GRACE_US;
    let last = empty(&mut test, Moves::default());
    assert_eq!(places(&last), [(here, None)]);
    assert_eq!(last.frames.ended, [earth]);
}

/// The zones' servers count slots by their own clocks. A player's shot is
/// judged in the numbers of the zone that judges it, or one whose clock is
/// behind would take what they saw for the future and not look back at all.
#[test]
fn a_zone_with_a_clock_behind_hears_its_own_numbers() {
    let mut test = Test::new();
    for round in 0..3 {
        test.now += 50_000;
        test.slot = 100 + round;
        test.hear(A, News::default());
        test.slot = 70 + round;
        test.hear(B, News::default());
        // The slots differ, so it waits for more as long as it may.
        test.now += test.merge.patience;
        test.published();
    }
    let newest = f64::from(test.merge.tick);
    assert_eq!(test.merge.slot_of(A, newest - 1.0), Some(101.0));
    assert_eq!(test.merge.slot_of(B, newest - 1.0), Some(71.0));
}
