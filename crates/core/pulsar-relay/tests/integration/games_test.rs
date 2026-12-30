//! A host and a player of a game meet through a real relay, over real sockets.

use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use pulsar_net::game::{bind, Channel, Client, Event, Host, HOST as THE_HOST};
use pulsar_net::relay::{locate, Line, LocateError, State, Whereabouts, HOST};
use pulsar_relay::metrics::Metrics;
use pulsar_relay::{Config, Games};
use tokio::sync::mpsc;

const TIMEOUT_US: u64 = 10_000_000;

fn located(relay: &str, bound: std::net::SocketAddr) -> Receiver<Result<Whereabouts, LocateError>> {
    let (tell, told) = channel();
    tell.send(locate(relay, bound)).unwrap();
    told
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_joins_by_the_code_the_host_was_given() {
    let config = Config {
        udp_bind: "127.0.0.1:0".parse().unwrap(),
        ..Config::default()
    };
    let games = Games::new(&config).unwrap();
    let relay = games.address().unwrap().to_string();
    let metrics = std::sync::Arc::new(Metrics::new().unwrap());
    let (stop, stopped) = mpsc::channel(1);
    let serving = tokio::spawn({
        let metrics = metrics.clone();
        async move { games.run(&metrics, stopped).await }
    });

    tokio::task::spawn_blocking(move || {
        let started = Instant::now();
        let now = || started.elapsed().as_micros() as u64;
        let socket = || bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let socket_of_host = socket();
        let sought = located(&relay, socket_of_host.local_addr().unwrap());
        let (line, hosting) = Line::host(socket_of_host, sought).unwrap();
        let mut host = Host::new(Box::new(line), Some("pw"), TIMEOUT_US).unwrap();
        let mut player: Option<Client> = None;
        let mut heard = (Vec::new(), Vec::new());
        let done = |heard: &(Vec<Event>, Vec<Event>)| {
            let to_player = Event::Message(THE_HOST, b"hello".to_vec());
            heard.0.contains(&Event::Connected(1)) && heard.1.contains(&to_player)
        };
        let mut greeted = false;
        while !done(&heard) {
            assert!(started.elapsed() < Duration::from_secs(20), "timed out");
            host.poll(now(), &mut heard.0);
            if !greeted && heard.0.contains(&Event::Connected(1)) {
                greeted = host.send(1, Channel::Main, b"hello");
            }
            host.flush(now());
            match (&mut player, hosting.state()) {
                (Some(player), _) => {
                    player.poll(now(), &mut heard.1);
                    player.flush(now());
                }
                (None, State::Ready(code)) => {
                    let socket = socket();
                    let sought = located(&relay, socket.local_addr().unwrap());
                    let (line, _) = Line::join(socket, sought, code).unwrap();
                    let line = Box::new(line);
                    player = Some(Client::new(line, HOST, Some("pw"), TIMEOUT_US).unwrap());
                }
                (None, _) => {}
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // The numbers are told once a second.
        std::thread::sleep(Duration::from_millis(1200));
    })
    .await
    .unwrap();

    let told = metrics.encode().unwrap();
    assert!(told.contains("pulsar_games_active 1"), "{told}");
    assert!(told.contains("pulsar_game_players_active 1"), "{told}");
    stop.send(()).await.unwrap();
    serving.await.unwrap().unwrap();
}
