//! The client against a local server: sessions over HTTP, and both WebSocket
//! protocols.

use std::future::Future;
use std::time::Duration;

use async_tungstenite::tokio::{accept_async, TokioAdapter};
use async_tungstenite::tungstenite::Message;
use async_tungstenite::WebSocketStream;
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

type Socket = WebSocketStream<TokioAdapter<TcpStream>>;

/// `create_session` blocks the thread it is polled on, so the client is not
/// called from inside a Tokio runtime here.
fn create_session(answer: ResponseTemplate) -> Result<(String, String)> {
    // reqwest is built without a TLS provider: the engine installs one.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(async {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/sessions"))
            .and(body_partial_json(json!({ "metadata": {} })))
            .respond_with(answer)
            .expect(1)
            .mount(&server)
            .await;
        server
    });
    // The address as a person gives it for the WebSocket.
    let url = format!("ws://{}/ws/", server.address());
    futures::executor::block_on(MultiuserClient::new(url).create_session())
}

#[test]
fn a_session_is_created_over_http() {
    let answer =
        ResponseTemplate::new(200).set_body_json(json!({ "session_id": "s1", "join_token": "t1" }));
    let (session, token) = create_session(answer).unwrap();
    assert_eq!((session.as_str(), token.as_str()), ("s1", "t1"));
}

#[test]
fn a_session_that_is_not_created_says_why() {
    let why = create_session(ResponseTemplate::new(503).set_body_string("full")).unwrap_err();
    assert!(
        why.to_string().contains("503") && why.to_string().contains("full"),
        "{why}"
    );

    let answer = ResponseTemplate::new(200).set_body_json(json!({ "session_id": "s1" }));
    let why = create_session(answer).unwrap_err();
    assert!(why.to_string().contains("missing join_token"), "{why}");
}

#[test]
fn addresses_are_turned_into_the_scheme_each_call_needs() {
    assert_eq!(
        http_base_url(" wss://relay.test/ws/ "),
        "https://relay.test"
    );
    assert_eq!(http_base_url("http://relay.test/"), "http://relay.test");
    assert_eq!(
        studio_session_url("https://studio.test/", "w", "me", "t", None),
        "wss://studio.test/api/v1/workspaces/w/session?user=me&token=t"
    );
    assert_eq!(
        studio_session_url("studio.test", "w", "me", "t", Some("e")),
        "ws://studio.test/api/v1/workspaces/w/environments/e/session?user=me&token=t"
    );
}

/// `future`, or a failed test when it does not end.
async fn soon<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .expect("nothing happened for 10 seconds")
}

/// A server for one connection: its address, and the socket once taken.
async fn listen() -> (String, JoinHandle<Socket>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let accepted = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        accept_async(stream).await.unwrap()
    });
    (address, accepted)
}

async fn say(socket: &mut Socket, message: Value) {
    socket
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
}

async fn hear(socket: &mut Socket) -> Value {
    loop {
        match soon(socket.next()).await.unwrap().unwrap() {
            Message::Text(text) => return serde_json::from_str(&text).unwrap(),
            Message::Close(_) => panic!("closed"),
            _ => {}
        }
    }
}

/// The status, once it is no longer `old`.
async fn status_after(client: &MultiuserClient, old: ConnectionStatus) -> ConnectionStatus {
    soon(async {
        loop {
            let status = client.status().await;
            if status != old {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}

#[tokio::test]
async fn a_relay_session_is_joined_and_left_by_the_server() {
    let (address, accepted) = listen().await;
    let mut client = MultiuserClient::new(format!("ws://{address}"));
    let identity = PeerIdentity {
        display_name: Some("Me".into()),
        ..Default::default()
    };
    let mut events = soon(client.connect("s".into(), "t".into(), Some(identity)))
        .await
        .unwrap();
    let mut server = soon(accepted).await.unwrap();

    let join = hear(&mut server).await;
    assert_eq!(join["type"], "join");
    assert_eq!(join["session_id"], "s");
    assert_eq!(join["join_token"], "t");
    assert_eq!(join["display_name"], "Me");
    // Connected only once the server says so.
    assert_eq!(client.status().await, ConnectionStatus::Connecting);

    // One the client cannot read is passed over.
    say(&mut server, json!({ "type": "from_a_newer_server" })).await;
    let joined = json!({
        "type": "joined", "session_id": "s", "peer_id": join["peer_id"], "participants": ["a"],
    });
    say(&mut server, joined).await;
    let event = soon(events.recv()).await.unwrap();
    assert!(
        matches!(&event, ServerMessage::Joined { participants, .. } if participants == &["a"]),
        "{event:?}"
    );
    assert_eq!(client.status().await, ConnectionStatus::Connected);

    server.close(None).await.unwrap();
    assert_eq!(
        status_after(&client, ConnectionStatus::Connected).await,
        ConnectionStatus::Disconnected
    );
}

#[tokio::test]
async fn a_studio_session_is_spoken_in_its_own_protocol() {
    let (address, accepted) = listen().await;
    let mut client = MultiuserClient::new(format!("http://{address}"));
    let mut events = soon(client.connect_to_workspace("w".into(), "t".into(), "me".into(), None))
        .await
        .unwrap();
    let mut server = soon(accepted).await.unwrap();

    say(
        &mut server,
        json!({ "type": "user_list", "users": ["me", "ann"] }),
    )
    .await;
    let event = soon(events.recv()).await.unwrap();
    assert!(
        matches!(&event, ServerMessage::Joined { session_id, peer_id, participants, .. }
            if session_id == "w" && peer_id == "me" && participants == &["me", "ann"]),
        "{event:?}"
    );
    assert_eq!(client.status().await, ConnectionStatus::Connected);

    say(&mut server, json!({ "type": "ping" })).await;
    assert_eq!(hear(&mut server).await, json!({ "type": "pong" }));

    let chat = ClientMessage::ChatMessage {
        session_id: "w".into(),
        peer_id: "me".into(),
        message: "hi".into(),
    };
    client.send(chat).await.unwrap();
    assert_eq!(
        hear(&mut server).await,
        json!({ "type": "chat", "user": "me", "text": "hi" })
    );

    // A second list is not a second join.
    say(&mut server, json!({ "type": "user_list", "users": [] })).await;
    say(&mut server, json!({ "type": "user_joined", "user": "bo" })).await;
    let event = soon(events.recv()).await.unwrap();
    assert!(
        matches!(&event, ServerMessage::PeerJoined { peer_id, .. } if peer_id == "bo"),
        "{event:?}"
    );
    say(&mut server, json!({ "type": "user_left", "user": "bo" })).await;
    let event = soon(events.recv()).await.unwrap();
    assert!(
        matches!(&event, ServerMessage::PeerLeft { peer_id, .. } if peer_id == "bo"),
        "{event:?}"
    );
    say(&mut server, json!({ "type": "state_patch", "x": 1 })).await;
    let event = soon(events.recv()).await.unwrap();
    assert!(
        matches!(&event, ServerMessage::ReplicationUpdate { data, .. }
            if serde_json::from_str::<Value>(data).unwrap() == json!({ "x": 1 })),
        "{event:?}"
    );

    say(
        &mut server,
        json!({ "type": "error", "message": "no room" }),
    )
    .await;
    let event = soon(events.recv()).await.unwrap();
    assert!(
        matches!(&event, ServerMessage::Error { message } if message == "no room"),
        "{event:?}"
    );
    assert_eq!(
        client.status().await,
        ConnectionStatus::Error("no room".into())
    );
}

#[tokio::test]
async fn a_connection_that_cannot_be_made_is_an_error() {
    // Taken and let go, so that nothing listens there.
    let address = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let mut client = MultiuserClient::new(format!("ws://{address}"));

    assert!(soon(client.connect("s".into(), "t".into(), None))
        .await
        .is_err());
    assert!(matches!(client.status().await, ConnectionStatus::Error(_)));
    assert!(client.send(ClientMessage::Ping).await.is_err());
}
