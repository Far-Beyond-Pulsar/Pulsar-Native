//! What part of a world a server program is: all of it, one zone, or the
//! gateway its players join (`--zones`, `--zone`, `--gateway`).

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use pulsar_settings::project::multiplayer as keys;

use super::host::{REPORT_EVERY, ZONE_IN_WORLD};
use super::stop::stop_signal_and_lines;
use super::{ServerOptions, STATUS_EVERY};
use crate::net::door::Command;
use crate::net::{setting, Gateway, RefusedPlayers};
use crate::save::SaveStore;
use crate::zones::world::WorldFile;
use crate::zones::{Zone, ZoneMap};

/// Where a server of a world in zones without `--zone-secret-file` takes what
/// its servers know.
const SECRET_VARIABLE: &str = "PULSAR_ZONE_SECRET";
/// What is shorter could be guessed.
const SHORTEST_SECRET: usize = 16;

/// See the module doc.
pub(super) enum Part {
    Whole,
    Zone {
        map: Arc<ZoneMap>,
        me: Zone,
    },
    Gateway {
        ground: Ground,
        number: u8,
    },
    /// A server of whichever zone needs one.
    Host {
        file: WorldFile,
        address: String,
    },
    Director {
        file: WorldFile,
    },
}

/// Which zones a world is in.
pub(super) enum Ground {
    /// Always these.
    Stays(Arc<ZoneMap>),
    /// Those the director says.
    Changes(WorldFile),
}

impl Part {
    pub(super) fn of(options: &ServerOptions) -> Result<Self, String> {
        let Some(path) = &options.zones else {
            let stray = [
                ("--zone", options.zone.is_some()),
                ("--gateway", options.gateway.is_some()),
                ("--host", options.host.is_some()),
                ("--director", options.director),
                ("--zone-listen", options.zone_listen.is_some()),
                ("--zone-secret-file", options.zone_secret_file.is_some()),
            ];
            let stray = stray.iter().find(|(_, given)| *given);
            return match stray {
                Some((flag, _)) => Err(format!("{flag} needs --zones FILE")),
                None => Ok(Self::Whole),
            };
        };
        let text = engine_fs::virtual_fs::read_to_string(path)
            .map_err(|error| format!("--zones {}: {error}", path.display()))?;
        let wrong = |error| format!("--zones {}: {error}", path.display());
        if options.metrics.is_some() && !options.director {
            return Err("--metrics is for the director: it knows all zones".to_owned());
        }
        if let Some(file) = WorldFile::read(&text).map_err(wrong)? {
            return Self::of_changing(options, file);
        }
        if options.host.is_some() || options.director {
            return Err(format!(
                "--host and --director are for zones that change: {} does not say where the \
                 director is",
                path.display()
            ));
        }
        let map = Arc::new(ZoneMap::read(&text).map_err(wrong)?);
        match (&options.zone, options.gateway) {
            (Some(name), None) => {
                let me = map
                    .named(name)
                    .ok_or_else(|| format!("--zone: {} has no zone `{name}`", path.display()))?;
                if options.world().is_none() {
                    return Err(
                        "--zone needs --world: what goes from one zone to another is \
                                safe only when both keep what they have"
                            .to_owned(),
                    );
                }
                options.has_no_players()?;
                Ok(Self::Zone { map, me })
            }
            (None, Some(number)) => {
                let ground = Ground::Stays(map);
                Ok(Self::Gateway { ground, number })
            }
            _ => Err("--zones needs --zone NAME or --gateway N, one of them".to_owned()),
        }
    }

    /// Of a world whose zones change.
    fn of_changing(options: &ServerOptions, file: WorldFile) -> Result<Self, String> {
        let part = match (&options.host, options.director, options.gateway) {
            (Some(address), false, None) => Self::Host {
                file,
                address: address.clone(),
            },
            (None, true, None) => Self::Director { file },
            (None, false, Some(number)) => {
                let ground = Ground::Changes(file);
                return Ok(Self::Gateway { ground, number });
            }
            _ => {
                return Err(
                    "a world with a director needs --host ADDRESS, --gateway N or --director, \
                     one of them"
                        .to_owned(),
                )
            }
        };
        options.has_no_players()?;
        let world = options.world().unwrap_or_default();
        if !world.contains(ZONE_IN_WORLD) {
            return Err(format!(
                "--world needs {ZONE_IN_WORLD} in it: each zone is kept in a place of its own, \
                 which any of the servers can open"
            ));
        }
        Ok(part)
    }
}

impl ServerOptions {
    /// Whether nothing was given that is about players, who join a gateway.
    fn has_no_players(&self) -> Result<(), String> {
        let of_players = [
            ("--port", self.port.is_some()),
            ("--max-players", self.max_players.is_some()),
            ("--password-file", self.password_file.is_some()),
            ("--refused-players", self.refused_players.is_some()),
            ("--browsers", self.browsers),
            ("--certificate", self.certificate.is_some()),
        ];
        match of_players.iter().find(|(_, given)| *given) {
            Some((flag, _)) => Err(format!("{flag} is for the gateway: players join there")),
            None => Ok(()),
        }
    }

    /// What the servers of a world in zones know, and nobody else: who has it
    /// can be one of them.
    pub(super) fn zone_secret(&self) -> Result<String, String> {
        let secret = match &self.zone_secret_file {
            Some(path) => engine_fs::virtual_fs::read_to_string(path)
                .map_err(|error| format!("--zone-secret-file {}: {error}", path.display()))?,
            None => std::env::var(SECRET_VARIABLE).unwrap_or_default(),
        };
        let secret = secret.trim();
        if secret.len() < SHORTEST_SECRET {
            return Err(format!(
                "the servers of a world in zones need a secret of {SHORTEST_SECRET} characters or \
                 more, the same for all: --zone-secret-file FILE or {SECRET_VARIABLE}"
            ));
        }
        Ok(secret.to_owned())
    }
}

/// Whom a gateway does not let in.
fn refused_players(options: &ServerOptions) -> Result<RefusedPlayers, String> {
    let beside_the_saves = || {
        let store = SaveStore::of_content(&pulsar_content::current()?);
        Some(store.dir().join(crate::net::REFUSED_FILE))
    };
    let file = options.refused_players.clone().or_else(beside_the_saves);
    file.map_or_else(|| Ok(RefusedPlayers::default()), RefusedPlayers::open)
}

/// Be the gateway `number` of the world on `ground` until told to stop.
pub(super) fn run_gateway(
    options: &ServerOptions,
    ground: &Ground,
    number: u8,
) -> Result<(), String> {
    let (stop, lines) = stop_signal_and_lines(options.stdin);
    let refused = refused_players(options)?;
    let port = options.port.unwrap_or_else(|| setting(keys::PORT) as u16);
    let password = options.password()?;
    let secret = options.zone_secret()?;
    let address = ([0, 0, 0, 0], port).into();
    let (password, most) = (password.as_deref(), options.max_players);
    let gateway = match ground {
        Ground::Stays(map) => {
            Gateway::open(number, map, &secret, address, password, most, refused).map(Some)
        }
        Ground::Changes(file) => {
            let director = (file.director.as_str(), secret.as_str());
            Gateway::open_directed(number, director, address, password, most, refused, &stop)
        }
    };
    let Some(mut gateway) = gateway.map_err(|error| error.to_string())? else {
        return Ok(());
    };
    if let Some(certificate) = options.certificate()? {
        let admitted = gateway.admit_browsers(certificate);
        admitted.map_err(|error| format!("browsers cannot join: {error}"))?;
    }
    let mut status = Instant::now() + STATUS_EVERY;
    let mut report = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if !gateway.step() {
            return Err("The network thread ended".to_owned());
        }
        for line in lines.try_iter() {
            let said = Command::read(&line).and_then(|command| gateway.obey(command));
            super::answer(&line, said);
        }
        if Instant::now() >= report {
            gateway.report();
            report = Instant::now() + REPORT_EVERY;
        }
        if Instant::now() >= status {
            let now = gateway.status();
            let load = gateway.load();
            tracing::info!(
                zones = now.zones,
                of = now.of,
                players = now.players,
                objects = now.objects,
                queued_bytes = load.queued_bytes,
                turned_away = load.turned_away,
                "Status"
            );
            status = Instant::now() + STATUS_EVERY;
        }
    }
    tracing::info!("The gateway stops");
    gateway.close();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(arguments: &[&str]) -> Result<Part, String> {
        let options = ServerOptions::from_args(arguments.iter().copied()).unwrap();
        Part::of(&options)
    }

    #[test]
    fn a_server_knows_what_part_of_the_world_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("zones.json");
        std::fs::write(
            &file,
            r#"{ "zones": { "west": "a:1", "east": "b:1" },
                 "ground": { "x": 0, "below": "west", "above": "east" } }"#,
        )
        .unwrap();
        let zones = format!("--zones={}", file.display());
        let zones = zones.as_str();
        assert!(matches!(part(&[]), Ok(Part::Whole)));
        let gateway = part(&[zones, "--gateway", "2", "--port", "9000"]);
        assert!(matches!(gateway, Ok(Part::Gateway { number: 2, .. })));
        let east = part(&[zones, "--zone", "east", "--world", "east.world"]);
        assert!(matches!(east, Ok(Part::Zone { map, me }) if map.name(me) == "east"));

        let zone = [zones, "--world=w", "--zone"];
        let with = |more: &[&str]| part(&[&zone[..], more].concat());
        for (wrong, why) in [
            (part(&["--zone", "east"]), "needs --zones"),
            (part(&["--gateway", "1"]), "needs --zones"),
            (part(&["--zones", "no.json", "--gateway", "1"]), "no.json"),
            (part(&[zones]), "--zone NAME or --gateway N"),
            (part(&[zones, "--zone", "east"]), "--world"),
            (with(&["south"]), "no zone `south`"),
            (with(&["east", "--gateway", "1"]), "one of them"),
            (with(&["east", "--port", "9000"]), "for the gateway"),
            (with(&["east", "--max-players", "9"]), "for the gateway"),
        ] {
            let Err(error) = wrong else {
                panic!("it is taken: {why}");
            };
            assert!(error.contains(why), "{error}");
        }
    }

    #[test]
    fn a_server_of_a_world_that_changes_knows_its_part() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| {
            let file = dir.path().join(name);
            std::fs::write(&file, text).unwrap();
            format!("--zones={}", file.display())
        };
        let changing = write("world.json", r#"{ "director": "d:1" }"#);
        let fixed = write(
            "zones.json",
            r#"{ "zones": { "a": "a:1" }, "ground": "a" }"#,
        );
        let kept = "--world={zone}.world";
        let with = |more: &[&str]| part(&[&[changing.as_str()], more].concat());

        let host = with(&["--host", "h:1", kept]);
        assert!(matches!(host, Ok(Part::Host { address, .. }) if address == "h:1"));
        let director = with(&["--director", "--metrics", "m:1", kept]);
        assert!(matches!(director, Ok(Part::Director { file }) if file.director == "d:1"));
        let gateway = with(&["--gateway", "3", "--port", "9000"]);
        let number = gateway.map(|it| match it {
            Part::Gateway {
                ground: Ground::Changes(_),
                number,
            } => number,
            _ => 0,
        });
        assert_eq!(number, Ok(3));

        for (wrong, why) in [
            (part(&["--host", "h:1"]), "needs --zones"),
            (part(&["--director"]), "needs --zones"),
            (with(&[]), "one of them"),
            (with(&["--zone", "a"]), "one of them"),
            (with(&["--host", "h:1", "--director", kept]), "one of them"),
            (with(&["--host", "h:1", "--gateway", "1"]), "one of them"),
            (with(&["--host", "h:1", "--world", "w"]), "{zone}"),
            (with(&["--host", "h:1", "--port", "1", kept]), "the gateway"),
            (with(&["--host", "h:1", "--metrics", "m:1"]), "director"),
            (part(&[&fixed, "--host", "h:1", kept]), "zones that change"),
            (part(&[&fixed, "--director", kept]), "zones that change"),
        ] {
            let Err(error) = wrong else {
                panic!("it is taken: {why}");
            };
            assert!(error.contains(why), "{error}");
        }
    }

    #[test]
    fn a_secret_that_can_be_guessed_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("secret");
        let options = ServerOptions {
            zone_secret_file: Some(file.clone()),
            ..Default::default()
        };
        assert!(options.zone_secret().is_err(), "missing");
        std::fs::write(&file, "fifteen letters").unwrap();
        assert!(options.zone_secret().is_err(), "short");
        std::fs::write(&file, "a sentence that nobody knows\n").unwrap();
        let secret = options.zone_secret();
        assert_eq!(secret.as_deref(), Ok("a sentence that nobody knows"));
    }
}
