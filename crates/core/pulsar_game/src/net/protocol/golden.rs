//! The bytes of every message, kept in `golden.txt`. A change of the bytes is
//! another protocol: two builds that call it by the same [`PROTOCOL`] would
//! read each other wrongly.
//!
//! After raising [`PROTOCOL`], write the file again:
//! `PULSAR_WRITE_WIRE=1 cargo test -p pulsar_game --lib wire_bytes`.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use bincode::error::DecodeError;
use pulsar_class::replication::{Entries, Heads};
use pulsar_scene_model::piloted::Held;

use super::*;
use crate::logs::{Name, Said};

const FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/net/protocol/golden.txt");

fn server_messages() -> Vec<(&'static str, ServerMessage)> {
    let log = |said| ServerMessage::Log {
        since: 3,
        piece: Piece {
            log: Name {
                object: "rock".into(),
                class: "Dug".into(),
                nth: 2,
            },
            run: 4,
            said,
        },
    };
    let layer = |state| ServerMessage::Layer {
        layer: "night".into(),
        state,
        unloaded: true,
    };
    vec![
        (
            "welcome",
            ServerMessage::Welcome {
                protocol: PROTOCOL,
                player: 300,
                level: Some("levels/a".into()),
                hash: None,
                since: 70_000,
                position_step: 0.002,
                cell_size: 50.0,
                layout: 0x0123_4567_89AB_CDEF,
                send_hz: 30.0,
                by_name: true,
            },
        ),
        (
            "refused",
            ServerMessage::Refused {
                reason: "full".into(),
            },
        ),
        (
            "level",
            ServerMessage::Level {
                tick: 300,
                level: None,
                hash: None,
            },
        ),
        (
            "spawn",
            ServerMessage::Spawn {
                net: 7,
                stable_id: "door".into(),
                name: "Door".into(),
                class: "Gate".into(),
                copy_of: "gate".into(),
                role: "exit".into(),
                values: 2,
                schema: 9,
            },
        ),
        (
            "values",
            ServerMessage::Values {
                tick: 300,
                lasting: true,
                bytes: vec![1, 2, 250],
            },
        ),
        (
            "left",
            ServerMessage::Left {
                tick: 300,
                objects: vec![1, 500],
                segments: vec![70_000],
            },
        ),
        (
            "gone",
            ServerMessage::Gone {
                tick: 300,
                objects: vec![8],
            },
        ),
        (
            "destroyed",
            ServerMessage::Destroyed {
                stable_id: "crate".into(),
            },
        ),
        ("layer_off", layer(LayerState::Off)),
        ("layer_ready", layer(LayerState::Ready)),
        ("layer_on", layer(LayerState::On)),
        (
            "owns",
            ServerMessage::Owns {
                net: 7,
                yours: true,
            },
        ),
        ("controls", ServerMessage::Controls { net: 7, turn: 2 }),
        ("call", ServerMessage::Call(call(Some(12.5)))),
        (
            "log_anew",
            log(Said::Anew(Heads::from_iter([(1, 5), (2, 300)]))),
        ),
        (
            "log_entries",
            log(Said::Entries(Entries {
                author: 1,
                first: 6,
                count: 2,
                bytes: vec![9, 8],
            })),
        ),
        (
            "state",
            ServerMessage::State {
                since: 3,
                piece: states::Piece {
                    state: "doors".into(),
                    key: u64::MAX,
                    bytes: vec![4],
                },
            },
        ),
        ("bye", ServerMessage::Bye),
        (
            "refused_for_good",
            ServerMessage::RefusedForGood {
                reason: "removed".into(),
            },
        ),
    ]
}

fn call(seen: Option<f64>) -> Call {
    Call {
        net: 7,
        function: 500,
        args: vec![1, 0, 255],
        seen,
    }
}

fn client_messages() -> Vec<(&'static str, ClientMessage)> {
    vec![
        (
            "player",
            ClientMessage::Player {
                protocol: PROTOCOL,
                proof: vec![5; 4],
            },
        ),
        ("ready", ClientMessage::Ready { since: 70_000 }),
        ("call", ClientMessage::Call(call(None))),
        ("bye", ClientMessage::Bye),
    ]
}

fn ask() -> Ask {
    let held = Held {
        jump: true,
        sprint: true,
        ..Held::default()
    };
    Ask::new([0.5, 0.0, -1.0], 90.0, -30.0, held)
}

fn loose() -> Vec<(&'static str, Loose)> {
    let stand = Stand {
        frame: Some(31),
        position: [1.5, -2.0e9, 0.25],
        stance: Some([0.0, 0.0, 0.0, 1.0]),
        velocity: [1.0, -1.0],
        vertical: 2.0,
        drift: [0.5, -0.5],
        grounded: true,
        height: 1.8,
        sinks: 0.5,
    };
    vec![
        ("call", Loose::Call(call(None))),
        (
            "asks",
            write_asks(3, [(5, ask()), (6, ask())].into_iter()).expect("two asks"),
        ),
        ("stood", Loose::Stood(Stood::new(3, 6, stand))),
        (
            "steers",
            Loose::Steers {
                number: 4,
                steered: vec![Steered {
                    net: 7,
                    asks: vec![1, 2],
                }],
            },
        ),
        (
            "answers",
            Loose::Answers(vec![Answered {
                net: 7,
                answer: vec![3],
            }]),
        ),
        ("say", Loose::Say(vec![1, 2, 3])),
        (
            "voice",
            Loose::Voice(Voice {
                player: 2,
                net: 7,
                by_channel: true,
                packet: vec![6, 7],
            }),
        ),
    ]
}

/// A line of the file: `name` and what goes on the wire.
fn line(out: &mut BTreeMap<String, String>, name: String, bytes: &[u8]) {
    let mut hex = String::new();
    for byte in bytes {
        write!(hex, "{byte:02x}").expect("a string takes it");
    }
    assert!(out.insert(name, hex).is_none(), "two samples of one name");
}

/// Every variant of `T` has a sample: the number after the last is none.
fn all_sampled<T: Encode + Decode<()> + std::fmt::Debug>(samples: &[(&str, T)]) {
    let numbers: std::collections::BTreeSet<u8> = samples
        .iter()
        .map(|(_, message)| encode(message)[0])
        .collect();
    let next = numbers.len() as u8;
    assert_eq!(numbers.last(), Some(&(next - 1)), "a variant has no sample");
    let read = bincode::decode_from_slice::<T, _>(&[next; 64], format());
    assert!(
        matches!(read, Err(DecodeError::UnexpectedVariant { .. })),
        "variant {next} has no sample: {read:?}"
    );
}

fn wire() -> BTreeMap<String, String> {
    let (server, client, loose) = (server_messages(), client_messages(), loose());
    all_sampled(&server);
    all_sampled(&client);
    all_sampled(&loose);
    let mut out = BTreeMap::new();
    line(&mut out, "protocol".into(), &PROTOCOL.to_le_bytes());
    for (name, message) in &server {
        line(&mut out, format!("server.{name}"), &encode(message));
    }
    for (name, message) in &client {
        line(&mut out, format!("client.{name}"), &encode(message));
    }
    for (name, message) in &loose {
        line(&mut out, format!("loose.{name}"), &encode(message));
    }
    let report = Report {
        ack: Ack {
            newest: 70_000,
            received: u64::MAX - 5,
        },
        frame: FrameKey(31),
        view: [1.5, -2.0e9, 0.0],
    };
    line(&mut out, "report".into(), &report.to_bytes());
    // How the bytes of an object's state lie, as both ends build it.
    let layout = super::super::layout(0.002, 50.0).fingerprint();
    line(&mut out, "layout".into(), &layout.to_le_bytes());
    out
}

fn read(file: &str) -> BTreeMap<String, String> {
    let lines = file.lines().filter_map(|line| line.split_once(' '));
    lines.map(|(name, hex)| (name.into(), hex.into())).collect()
}

#[test]
fn wire_bytes_are_those_of_this_protocol() {
    let now = wire();
    let kept = read(&std::fs::read_to_string(FILE).unwrap_or_default());
    let same_protocol = kept.get("protocol") == now.get("protocol");
    if std::env::var_os("PULSAR_WRITE_WIRE").is_some() {
        let changed = kept
            .iter()
            .any(|(name, hex)| now.get(name).is_some_and(|now| now != hex));
        assert!(!(same_protocol && changed), "raise PROTOCOL first");
        let file: String = now.iter().map(|(n, h)| format!("{n} {h}\n")).collect();
        std::fs::write(FILE, file).expect("the file can be written");
        return;
    }
    assert!(
        same_protocol,
        "PROTOCOL changed: write golden.txt again (see this module)"
    );
    for (name, hex) in &now {
        assert_eq!(
            kept.get(name),
            Some(hex),
            "`{name}` is not as it was: raise PROTOCOL, then write golden.txt again"
        );
    }
    assert_eq!(kept.len(), now.len(), "golden.txt has a line of no message");
}
