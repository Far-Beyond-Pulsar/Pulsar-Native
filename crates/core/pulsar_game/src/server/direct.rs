//! The program that decides where the borders of a world are and which server
//! has which zone (`--director`, `crate::zones::director`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use editor_task_queue::{ThreadRole, ThreadSpec};
use parking_lot::Mutex;

use super::host::ZONE_IN_WORLD;
use super::{stop_signal, ServerOptions, STATUS_EVERY};
use crate::zones::director::Director;
use crate::zones::links::{End, Links};
use crate::zones::office::Office;
use crate::zones::says::GatewayLoad;
use crate::zones::world::WorldFile;

/// How long it sleeps before it listens again.
const POLL: Duration = Duration::from_millis(5);
/// How often its numbers are taken.
const COUNT_EVERY: Duration = Duration::from_secs(1);
/// How long someone who asks for the numbers may take to do so.
const PATIENCE: Duration = Duration::from_secs(1);

/// Direct the world of `file` until told to stop. The zones go on without it.
pub(super) fn run_director(options: &ServerOptions, file: &WorldFile) -> Result<(), String> {
    let stop = stop_signal(options.stdin);
    let secret = options.zone_secret()?;
    let listen = options.zone_listen.as_deref().unwrap_or(&file.director);
    let links = Links::new(End::Director, &secret, Some(listen), Vec::new())
        .map_err(|error| format!("cannot listen on {listen} for the servers: {error}"))?;
    let place = options.world().unwrap_or_default();
    let place = place.replace(ZONE_IN_WORLD, "director");
    let store = pulsar_world_store::open(&place).map_err(|error| format!("--world: {error}"))?;
    let mut office = Office::open(links, store, file.border, file.rules)
        .map_err(|error| format!("--world: {error}"))?;
    let numbers = Arc::new(Mutex::new(numbers_of(&office)));
    if let Some(address) = &options.metrics {
        tell_numbers(address, Arc::clone(&numbers))
            .map_err(|error| format!("--metrics {address}: {error}"))?;
    }
    let now = Instant::now();
    let (mut count, mut status) = (now, now + STATUS_EVERY);
    while !stop.load(Ordering::Relaxed) {
        office.step().map_err(|error| error.to_string())?;
        let now = Instant::now();
        if now >= count {
            *numbers.lock() = numbers_of(&office);
            count = now + COUNT_EVERY;
        }
        if now >= status {
            log_status(office.director());
            status = now + STATUS_EVERY;
        }
        std::thread::sleep(POLL);
    }
    tracing::info!("The director stops");
    Ok(())
}

fn log_status(director: &Director) {
    let (spares, zones) = director.status();
    let most = zones.iter().max_by(|a, b| a.load.total_cmp(&b.load));
    tracing::info!(
        zones = zones.len(),
        without_a_server = zones.iter().filter(|zone| zone.server.is_none()).count(),
        spares,
        players = zones.iter().map(|zone| zone.players).sum::<u32>(),
        objects = zones.iter().map(|zone| zone.objects).sum::<u32>(),
        most_load = most.map_or(0.0, |zone| zone.load),
        "Status"
    );
}

/// How the zones do, as Prometheus reads it.
fn numbers_of(office: &Office) -> String {
    numbers(office.director(), office.refused(), office.gateways())
}

fn numbers(director: &Director, refused: u64, gateways: &BTreeMap<u8, GatewayLoad>) -> String {
    let (spares, zones) = director.status();
    let mut text = String::new();
    let mut family = |name: &str, kind: &str, help: &str, values: &[(String, f64)]| {
        // Writing to a `String` cannot fail.
        let _ = writeln!(text, "# HELP pulsar_{name} {help}");
        let _ = writeln!(text, "# TYPE pulsar_{name} {kind}");
        for (labels, value) in values {
            let _ = writeln!(text, "pulsar_{name}{labels} {value}");
        }
    };
    let one = |value: f64| [(String::new(), value)];
    let zones_of = zones.len() as f64;
    family("zones", "gauge", "Zones the world is in.", &one(zones_of));
    let help = "Servers that wait for a zone.";
    family("spare_servers", "gauge", help, &one(spares as f64));
    let help = "Zones that were split.";
    let splits = one(director.splits as f64);
    family("zone_splits_total", "counter", help, &splits);
    let help = "Zones that gave their ground to others.";
    let merges = one(director.merges as f64);
    family("zone_merges_total", "counter", help, &merges);
    let help = "Connections refused: another version, or no server of this world.";
    let refused = one(refused as f64);
    family("refused_connections_total", "counter", help, &refused);
    let each = |value: &dyn Fn(&crate::zones::director::ZoneStatus) -> f64| {
        let values = zones.iter();
        let values = values.map(|it| (format!("{{zone=\"{}\"}}", it.zone), value(it)));
        values.collect::<Vec<_>>()
    };
    let up = zones.iter().map(|it| {
        let server = it.server.as_deref().unwrap_or_default();
        let labels = format!("{{zone=\"{}\",server=\"{server}\"}}", it.zone);
        (labels, f64::from(u8::from(!server.is_empty())))
    });
    let help = "Whether it has a server, and where that is.";
    family("zone_up", "gauge", help, &up.collect::<Vec<_>>());
    let help = "How much of its time the server needs; from 1 on it is too slow.";
    let load = each(&|zone| f64::from(zone.load));
    family("zone_load", "gauge", help, &load);
    let players = each(&|zone| f64::from(zone.players));
    family("zone_players", "gauge", "Players in it.", &players);
    let objects = each(&|zone| f64::from(zone.objects));
    let help = "Objects in it that players see.";
    family("zone_objects", "gauge", help, &objects);
    let waits = each(&|zone| f64::from(u8::from(zone.logs_wait)));
    let help = "Whether it has nothing but logs, such as what was dug, that the first zone has \
                not stored yet: until then it does not rest.";
    family("zone_logs_wait", "gauge", help, &waits);
    let parcels = each(&|zone| f64::from(zone.parcels));
    let help = "Parcels on their way to other zones, or waiting for them.";
    family("zone_waiting_parcels", "gauge", help, &parcels);
    let bytes = each(&|zone| zone.parcel_bytes as f64);
    let help = "How much is in those parcels.";
    family("zone_waiting_bytes", "gauge", help, &bytes);
    let full = each(&|zone| f64::from(zone.full));
    let help = "Zones that so much waits for that nothing more goes there.";
    family("zone_full_neighbours", "gauge", help, &full);
    let unread = each(&|zone| f64::from(zone.unread));
    let help = "Zones from which something came that it cannot read.";
    family("zone_unread_neighbours", "gauge", help, &unread);
    let lost = each(&|zone| zone.lost as f64);
    let help = "Parcels for it that never came.";
    family("zone_lost_parcels_total", "counter", help, &lost);
    let refused = each(&|zone| zone.refused as f64);
    let help = "Connections it refused: another version or other content, or no server.";
    family("zone_refused_connections_total", "counter", help, &refused);
    let each_gateway = |value: fn(&GatewayLoad) -> u64| {
        let values = gateways.iter();
        let values = values.map(|(it, load)| (format!("{{gateway=\"{it}\"}}"), value(load) as f64));
        values.collect::<Vec<_>>()
    };
    let help = "Bytes of reliable messages that wait for its players.";
    let queued = each_gateway(|load| load.queued_bytes);
    family("gateway_queued_bytes", "gauge", help, &queued);
    let help = "The same for the player with the most.";
    let most = each_gateway(|load| load.most_queued_bytes);
    family("gateway_most_queued_bytes", "gauge", help, &most);
    let help = "Players it did not let in.";
    let away = each_gateway(|load| load.turned_away);
    family("gateway_turned_away_players_total", "counter", help, &away);
    text
}

/// Answer whoever asks for `numbers` at `address`, over HTTP.
fn tell_numbers(address: &str, numbers: Arc<Mutex<String>>) -> std::io::Result<()> {
    let listener = TcpListener::bind(address)?;
    let address = listener.local_addr()?;
    tracing::info!(%address, "Numbers");
    if !address.ip().is_loopback() {
        tracing::warn!(
            %address,
            "Whoever reaches this address reads the numbers, which name the servers: let only your own network reach it, or use 127.0.0.1"
        );
    }
    editor_task_queue::spawn_thread(
        ThreadSpec::new("metrics", ThreadRole::Io).owner("pulsar_game"),
        move || {
            // It ends with the process.
            for guest in listener.incoming().flatten() {
                let text = numbers.lock().clone();
                if let Err(error) = answer(guest, &text) {
                    tracing::debug!("Someone who asked for numbers went away: {error}");
                }
            }
        },
    )?;
    Ok(())
}

fn answer(mut guest: TcpStream, text: &str) -> std::io::Result<()> {
    guest.set_read_timeout(Some(PATIENCE))?;
    guest.set_write_timeout(Some(PATIENCE))?;
    // Whatever it asks for, there is one answer; it is heard out first, or its
    // side may drop the answer.
    let mut asked = [0; 4096];
    let mut length = 0;
    while length < asked.len() && !asked[..length].windows(4).any(|end| end == b"\r\n\r\n") {
        match guest.read(&mut asked[length..])? {
            0 => break,
            more => length += more,
        }
    }
    write!(
        guest,
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zones::directory::Directory;
    use crate::zones::says::{Report, ServerSays};
    use crate::zones::world::Rules;

    #[test]
    fn who_asks_gets_the_numbers() {
        let mut director = Director::new(Directory::new("w".into(), 50.0), Rules::default(), 0);
        let hello = ServerSays::Hello {
            address: "a:1".into(),
            zone: Some(0),
            has: true,
        };
        director.hear(1, hello, 0);
        let report = Report {
            load: 0.25,
            players: 7,
            logs_wait: true,
            parcels: 3,
            parcel_bytes: 2048,
            full: 1,
            unread: 2,
            lost: 5,
            refused: 6,
            ..Report::default()
        };
        director.hear(1, ServerSays::Report(report), 0);
        let load = GatewayLoad {
            queued_bytes: 900,
            most_queued_bytes: 700,
            turned_away: 8,
        };
        let text = numbers(&director, 4, &BTreeMap::from([(1, load)]));
        for line in [
            "pulsar_zones 1",
            "pulsar_zone_up{zone=\"0\",server=\"a:1\"} 1",
            "pulsar_zone_load{zone=\"0\"} 0.25",
            "pulsar_zone_players{zone=\"0\"} 7",
            "pulsar_zone_logs_wait{zone=\"0\"} 1",
            "# TYPE pulsar_zone_splits_total counter",
            "pulsar_refused_connections_total 4",
            "pulsar_zone_waiting_parcels{zone=\"0\"} 3",
            "pulsar_zone_waiting_bytes{zone=\"0\"} 2048",
            "pulsar_zone_full_neighbours{zone=\"0\"} 1",
            "pulsar_zone_unread_neighbours{zone=\"0\"} 2",
            "pulsar_zone_lost_parcels_total{zone=\"0\"} 5",
            "pulsar_zone_refused_connections_total{zone=\"0\"} 6",
            "pulsar_gateway_queued_bytes{gateway=\"1\"} 900",
            "pulsar_gateway_most_queued_bytes{gateway=\"1\"} 700",
            "pulsar_gateway_turned_away_players_total{gateway=\"1\"} 8",
        ] {
            assert!(text.lines().any(|it| it == line), "{line}\n{text}");
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut asks = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        asks.write_all(b"GET /metrics HTTP/1.1\r\nHost: it\r\n\r\n")
            .unwrap();
        answer(listener.accept().unwrap().0, &text).unwrap();
        let mut heard = String::new();
        asks.read_to_string(&mut heard).unwrap();
        let (head, body) = heard.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert_eq!(body, text);
    }
}
