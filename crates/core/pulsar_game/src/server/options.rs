//! A dedicated server's command line.

use std::path::PathBuf;

use pulsar_settings::project::multiplayer as keys;

use crate::net::Certificate;

/// Command-line options of a dedicated server. What is not given is the
/// project's (`project.multiplayer`).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ServerOptions {
    /// The UDP port to listen on.
    pub port: Option<u16>,
    /// The level to load, content-relative, instead of the startup level.
    pub level: Option<String>,
    pub max_players: Option<usize>,
    /// Ticks per second.
    pub tick_rate: Option<u32>,
    /// The file that holds what players must know to join.
    pub password_file: Option<PathBuf>,
    /// The players who are not let in, instead of the file beside the saves.
    pub refused_players: Option<PathBuf>,
    /// The session service that players find this server with, instead of the
    /// project's.
    pub session_service: Option<String>,
    /// Players in a browser may join, and are shown a certificate made here.
    pub browsers: bool,
    /// The same with this certificate and its key.
    pub certificate: Option<PathBuf>,
    pub certificate_key: Option<PathBuf>,
    /// Where the world is kept, so it goes on when the server starts again: a
    /// file, or the address of a Postgres database.
    pub world: Option<String>,
    /// The file that says which zones the world is in ([`crate::zones`]).
    pub zones: Option<PathBuf>,
    /// Be the server of this zone.
    pub zone: Option<String>,
    /// Be the gateway with this number: players join it, and it shows them all
    /// zones as one world.
    pub gateway: Option<u8>,
    /// Take zones of the world when its director says so; the other servers find
    /// this one at the address.
    pub host: Option<String>,
    /// Decide where the zones are and which server has which.
    pub director: bool,
    /// Tell the director's numbers here, over HTTP.
    pub metrics: Option<String>,
    /// Listen here for the other servers instead of at the zone's address in
    /// the file.
    pub zone_listen: Option<String>,
    /// The file with what the servers of the world know, and nobody else.
    pub zone_secret_file: Option<PathBuf>,
    /// Use this directory as the content instead of discovering it.
    pub content: Option<PathBuf>,
    /// Also write the log to this file.
    pub log: Option<PathBuf>,
    /// A line `stop` on the standard input stops it, and others are about its
    /// players.
    pub stdin: bool,
    /// Stop after this many ticks and print a report.
    pub ticks: Option<u64>,
}

/// Never with what `world` holds: a database's address may have its password.
impl std::fmt::Debug for ServerOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Every field is named, so that a new one cannot be forgotten.
        let Self {
            port,
            level,
            max_players,
            tick_rate,
            password_file,
            refused_players,
            session_service,
            browsers,
            certificate,
            certificate_key,
            world,
            zones,
            zone,
            gateway,
            host,
            director,
            metrics,
            zone_listen,
            zone_secret_file,
            content,
            log,
            stdin,
            ticks,
        } = self;
        f.debug_struct("ServerOptions")
            .field("port", port)
            .field("level", level)
            .field("max_players", max_players)
            .field("tick_rate", tick_rate)
            .field("password_file", password_file)
            .field("refused_players", refused_players)
            .field("session_service", session_service)
            .field("browsers", browsers)
            .field("certificate", certificate)
            .field("certificate_key", certificate_key)
            .field("world", &world.as_ref().map(|_| "<hidden>"))
            .field("zones", zones)
            .field("zone", zone)
            .field("gateway", gateway)
            .field("host", host)
            .field("director", director)
            .field("metrics", metrics)
            .field("zone_listen", zone_listen)
            .field("zone_secret_file", zone_secret_file)
            .field("content", content)
            .field("log", log)
            .field("stdin", stdin)
            .field("ticks", ticks)
            .finish()
    }
}

/// Where a server without `--password-file` takes its password.
const PASSWORD_VARIABLE: &str = "PULSAR_NET_PASSWORD";

/// Where a server without `--world` takes it from: an address may have a
/// password in it, which a command line would show to everyone on the machine.
const WORLD_VARIABLE: &str = "PULSAR_WORLD";

pub const USAGE: &str = "usage: <game>-server [--port N] [--level LEVEL] [--max-players N]\n\
    \n                     [--tick-rate HZ] [--password-file FILE] [--world WHERE]\
    \n                     [--session-service NAME] [--refused-players FILE]\
    \n                     [--browsers | --certificate FILE --certificate-key FILE]\
    \n                     [--content DIR] [--log FILE] [--stdin] [--ticks N]\
    \n                     [--zones FILE (--zone NAME | --gateway N\
    \n                                    | --host ADDRESS | --director)\
    \n                      [--zone-secret-file FILE] [--zone-listen ADDRESS]\
    \n                      [--metrics ADDRESS]]\n\
    \n  --port N              the UDP port to listen on\
    \n  --level LEVEL         the level to load, as a path in the content\
    \n  --max-players N       most players connected at once\
    \n  --tick-rate HZ        how often the world is simulated (1 to 240)\
    \n  --password-file FILE  who may join: players must give the text in FILE\
    \n                        (also PULSAR_NET_PASSWORD)\
    \n  --refused-players FILE  the players who are not let in, instead of\
    \n                        refused_players.json beside the game's saves; servers\
    \n                        may share it\
    \n  --session-service NAME  the service that players find this server with, instead\
    \n                        of the project's (`none`: by address only); the log has\
    \n                        what they join with\
    \n  --certificate FILE    players in a browser may join, and see this\
    \n                        certificate: PEM, signed for the server's name\
    \n                        and followed by those that vouch for it. The\
    \n                        file is read again every hour\
    \n  --certificate-key FILE\
    \n                        its key, also PEM\
    \n  --browsers            the same with one made here. The log has its hash,\
    \n                        which the page needs; another is made at each\
    \n                        start and every ten days\
    \n  --world WHERE         keep the world in this file, or in a database\
    \n                        (postgres://user@host/database#name), and go on\
    \n                        with it when the server starts again\
    \n                        (also PULSAR_WORLD); --level is for a new world\
    \n  --content DIR         read content from DIR instead of <exe dir>/Content or the project\
    \n  --log FILE            also write the log to FILE, up to the project's limit\
    \n  --stdin               stop as on Ctrl+C when the line `stop` comes in on\
    \n                        the standard input, for a program that started it.\
    \n                        Also about players: `players`, `remove NUMBER\
    \n                        [REASON]`, `refuse NUMBER|IDENTITY [REASON]`,\
    \n                        `allow IDENTITY` and `refused`; the log answers\
    \n  --ticks N             run N ticks, print a report, then exit\n\
    \n  One world on several servers, each with a part of the ground:\
    \n  --zones FILE          the zones, their servers and their ground; the same\
    \n                        for every server of the world\
    \n  --zone NAME           be the server of this zone; needs --world, its own\
    \n  --gateway N           be a gateway, which players join: N is 1 to 255,\
    \n                        another one for each\
    \n  --zone-secret-file FILE\
    \n                        what the servers know and nobody else, 16\
    \n                        characters or more (also PULSAR_ZONE_SECRET)\
    \n  --zone-listen ADDRESS listen here for the other servers, if not at the\
    \n                        zone's address in FILE\n\
    \n  Or with zones that are split when they are crowded: FILE says where the\
    \n  director is, {\"director\": \"ADDRESS\"}, and --world has {zone} in it, which\
    \n  stands for the name of each zone:\
    \n  --host ADDRESS        take a zone when there is one; the other servers\
    \n                        find this one at ADDRESS. Start one more than there\
    \n                        are zones, or as many as machines can take\
    \n  --director            split and join zones and give them to servers; one\
    \n                        for the world\
    \n  --metrics ADDRESS     tell how the zones do at http://ADDRESS/, as\
    \n                        Prometheus reads it; with --director";

fn number<T: std::str::FromStr>(flag: &str, raw: &str) -> Result<T, String> {
    raw.parse()
        .map_err(|_| format!("{flag}: `{raw}` is not a number it takes\n{USAGE}"))
}

impl ServerOptions {
    /// Parse arguments (without the program name).
    pub fn from_args<I, S>(args: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut options = Self::default();
        let mut args = args.into_iter().map(Into::into);
        while let Some(arg) = args.next() {
            let (flag, inline) = match arg.split_once('=') {
                Some((flag, value)) => (flag.to_owned(), Some(value.to_owned())),
                None => (arg, None),
            };
            if matches!(flag.as_str(), "--help" | "-h") {
                return Err(USAGE.to_owned());
            }
            let mut value = || {
                inline
                    .clone()
                    .or_else(|| args.next())
                    .ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))
            };
            match flag.as_str() {
                "--port" => options.port = Some(number(&flag, &value()?)?),
                "--level" => options.level = Some(value()?),
                "--max-players" => options.max_players = Some(number(&flag, &value()?)?),
                "--tick-rate" => {
                    let rate = number(&flag, &value()?)?;
                    if !(1..=240).contains(&rate) {
                        return Err(format!("--tick-rate: {rate} is not 1 to 240\n{USAGE}"));
                    }
                    options.tick_rate = Some(rate);
                }
                "--password-file" => options.password_file = Some(value()?.into()),
                "--refused-players" => options.refused_players = Some(value()?.into()),
                "--session-service" => options.session_service = Some(value()?),
                "--browsers" => options.browsers = true,
                "--certificate" => options.certificate = Some(value()?.into()),
                "--certificate-key" => options.certificate_key = Some(value()?.into()),
                "--world" => options.world = Some(value()?),
                "--zones" => options.zones = Some(value()?.into()),
                "--zone" => options.zone = Some(value()?),
                "--gateway" => {
                    let gateway: std::num::NonZeroU8 = number(&flag, &value()?)?;
                    options.gateway = Some(gateway.get());
                }
                "--host" => options.host = Some(value()?),
                "--director" => options.director = true,
                "--metrics" => options.metrics = Some(value()?),
                "--zone-listen" => options.zone_listen = Some(value()?),
                "--zone-secret-file" => options.zone_secret_file = Some(value()?.into()),
                "--content" => options.content = Some(value()?.into()),
                "--log" => options.log = Some(value()?.into()),
                "--stdin" => options.stdin = true,
                "--ticks" => options.ticks = Some(number(&flag, &value()?)?),
                other => return Err(format!("unknown argument `{other}`\n{USAGE}")),
            }
        }
        Ok(options)
    }

    /// Parse this process's arguments.
    pub fn from_env() -> Result<Self, String> {
        Self::from_args(std::env::args().skip(1))
    }

    /// How long a tick is.
    pub(super) fn step(&self) -> std::time::Duration {
        let project = || crate::net::setting(keys::TICK_RATE_HZ) as u32;
        let rate = self.tick_rate.unwrap_or_else(project);
        std::time::Duration::from_secs_f64(1.0 / f64::from(rate))
    }

    /// What players in a browser are shown; `None`: they cannot join.
    pub fn certificate(&self) -> Result<Option<Certificate>, String> {
        match (&self.certificate, &self.certificate_key) {
            (Some(certificate), Some(key)) if !self.browsers => Ok(Some(Certificate::Files {
                certificate: certificate.clone(),
                key: key.clone(),
            })),
            (None, None) => Ok(self.browsers.then_some(Certificate::MadeHere)),
            _ => Err(format!(
                "browsers need --browsers, or --certificate and --certificate-key\n{USAGE}"
            )),
        }
    }

    /// Where the world is kept; `None`: it ends with the server.
    pub fn world(&self) -> Option<String> {
        let world = self.world.clone();
        let world = world.or_else(|| std::env::var(WORLD_VARIABLE).ok());
        world.filter(|world| !world.is_empty())
    }

    /// What players must know to join; `None` lets everyone in. A password
    /// file that cannot be read or is empty is an error, never an open server.
    pub fn password(&self) -> Result<Option<String>, String> {
        let Some(path) = &self.password_file else {
            return Ok(std::env::var(PASSWORD_VARIABLE)
                .ok()
                .filter(|password| !password.is_empty()));
        };
        let text = engine_fs::virtual_fs::read_to_string(path)
            .map_err(|e| format!("--password-file {}: {e}", path.display()))?;
        let password = text.trim_end_matches(['\r', '\n']);
        if password.is_empty() {
            return Err(format!("--password-file {}: it is empty", path.display()));
        }
        Ok(Some(password.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_parses() {
        let none: [&str; 0] = [];
        assert_eq!(ServerOptions::from_args(none), Ok(ServerOptions::default()));
        let options = ServerOptions::from_args([
            "--port",
            "9000",
            "--level=levels/arena.level",
            "--max-players",
            "64",
            "--tick-rate=30",
            "--world=postgres://server@db/game#eu-1",
            "--session-service=none",
            "--stdin",
            "--ticks",
            "1000",
        ])
        .unwrap();
        assert_eq!(options.port, Some(9000));
        assert_eq!(options.level.as_deref(), Some("levels/arena.level"));
        assert_eq!(options.max_players, Some(64));
        assert_eq!(options.tick_rate, Some(30));
        let world = options.world();
        assert_eq!(world.as_deref(), Some("postgres://server@db/game#eu-1"));
        assert_eq!(options.session_service.as_deref(), Some("none"));
        assert!(options.stdin);
        assert_eq!(options.ticks, Some(1000));
    }

    #[test]
    fn a_wrong_command_line_is_refused() {
        for args in [
            &["--port"][..],
            &["--port", "70000"],
            &["--tick-rate", "0"],
            &["--tick-rate", "1000"],
            &["--headless"],
            &["--gateway", "0"],
            &["--gateway", "256"],
            &["--help"],
        ] {
            assert!(ServerOptions::from_args(args.iter().copied()).is_err());
        }
    }

    #[test]
    fn a_certificate_comes_with_its_key() {
        let certificate = |args: &[&str]| {
            let options = ServerOptions::from_args(args.iter().copied()).unwrap();
            options.certificate()
        };
        assert_eq!(certificate(&[]), Ok(None));
        assert_eq!(
            certificate(&["--browsers"]),
            Ok(Some(Certificate::MadeHere))
        );
        let files = ["--certificate=c", "--certificate-key=k"];
        let given = Certificate::Files {
            certificate: "c".into(),
            key: "k".into(),
        };
        assert_eq!(certificate(&files), Ok(Some(given)));
        assert!(certificate(&files[..1]).is_err());
        assert!(certificate(&files[1..]).is_err());
        assert!(certificate(&[files[0], files[1], "--browsers"]).is_err());
    }

    #[test]
    fn a_password_file_that_says_nothing_never_opens_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("password");
        let options = ServerOptions {
            password_file: Some(path.clone()),
            ..Default::default()
        };
        assert!(options.password().is_err(), "missing");
        std::fs::write(&path, "\n").unwrap();
        assert!(options.password().is_err(), "empty");
        std::fs::write(&path, "open sesame\n").unwrap();
        assert_eq!(options.password().unwrap().as_deref(), Some("open sesame"));
    }

    #[test]
    fn a_tick_rate_on_the_command_line_wins_over_the_projects() {
        let options = ServerOptions::from_args(["--tick-rate", "20"]).unwrap();
        assert_eq!(options.step(), std::time::Duration::from_millis(50));
        let project = ServerOptions::from_args(Vec::<String>::new()).unwrap();
        let rate = f64::from(crate::net::setting(keys::TICK_RATE_HZ) as u32);
        assert_eq!(
            project.step(),
            std::time::Duration::from_secs_f64(1.0 / rate)
        );
    }

    #[test]
    fn printing_the_options_does_not_show_a_database_password() {
        let options = ServerOptions {
            world: Some("postgres://server:hunter2@db/game".into()),
            port: Some(7777),
            ..ServerOptions::default()
        };
        let printed = format!("{options:?}");
        assert!(!printed.contains("hunter2"), "{printed}");
        assert!(printed.contains("7777"), "{printed}");
    }
}
