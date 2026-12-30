//! A host and a player of a game meet through a real relay, over real sockets.

use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use pulsar_net::game::{bind, Channel, Client, Event, Host, HOST as THE_HOST};
use join_codes::{HOST, Limits, Line, LocateError, State, Whereabouts, locate};
use join_relay::Relay;
use tokio::sync::oneshot;

const TIMEOUT_US: u64 = 10_000_000;

fn located(relay: &str, bound: std::net::SocketAddr) -> Receiver<Result<Whereabouts, LocateError>> {
    let (tell, told) = channel();
    tell.send(locate(relay, bound)).unwrap();
    told
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_joins_by_the_code_the_host_was_given() {
    let mut serving = Relay::new("127.0.0.1:0".parse().unwrap(), Limits::default()).unwrap();
    let relay = serving.address().unwrap().to_string();
    let (stop, stopped) = oneshot::channel::<()>();
    let served = tokio::spawn(async move {
        let stopped = async { stopped.await.unwrap_or(()) };
        serving.run(stopped).await.map(|()| serving.load())
    });

    tokio::task::spawn_blocking(move || {
        let started = Instant::now();
        let now = || started.elapsed().as_micros() as u64;
        let socket = || bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let socket_of_host = socket();
        let sought = located(&relay, socket_of_host.local_addr().unwrap());
        let (line, hosting) = Line::host(socket_of_host, sought).ok().unwrap();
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
        // Both leave at the end: the relay is asked while they are here.
        stop.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
    })
    .await
    .unwrap();

    let load = served.await.unwrap().unwrap();
    assert_eq!((load.games, load.players), (1, 1));
}
