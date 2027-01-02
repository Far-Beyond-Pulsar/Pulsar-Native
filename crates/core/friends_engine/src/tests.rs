//! The GitHub and relay calls, against a local server.

use std::cell::RefCell;

use serde_json::{json, Value};
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::types::{FriendsError, GistFriendEntry, RelationStatus};
use crate::{friends_service, gist_storage, relay_integration};

const GIST_FILE: &str = "engine_friends.json";

/// What a test signs in as, and the server it asks in place of GitHub.
#[derive(Clone)]
pub(crate) struct StandIn {
    pub api: String,
    pub token: String,
    pub login: String,
}

thread_local! {
    static STAND_IN: RefCell<Option<StandIn>> = const { RefCell::new(None) };
}

pub(crate) fn stand_in() -> Option<StandIn> {
    STAND_IN.with_borrow(Clone::clone)
}

/// GitHub and any relay. Its runtime answers while the test thread makes the
/// blocking calls.
struct Server {
    runtime: tokio::runtime::Runtime,
    server: MockServer,
}

impl Server {
    /// Signs this test's thread in as `login`. Each test uses its own: the id
    /// of one's own gist is kept by login.
    fn signed_in_as(login: &str) -> Self {
        // reqwest is built without a TLS provider: the engine installs one.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let server = runtime.block_on(MockServer::start());
        STAND_IN.set(Some(StandIn {
            api: server.uri(),
            token: "tok".to_owned(),
            login: login.to_owned(),
        }));
        Self { runtime, server }
    }

    fn mount(&self, mock: Mock) {
        self.runtime.block_on(mock.mount(&self.server));
    }

    fn answers(&self, verb: &str, at: &str, status: u16, body: Value) {
        self.mount(
            Mock::given(method(verb))
                .and(path(at))
                .respond_with(ResponseTemplate::new(status).set_body_json(body)),
        );
    }

    /// `login` has the gist `id` holding `content`.
    fn has_gist(&self, login: &str, id: &str, content: Value) {
        self.answers(
            "GET",
            &format!("/users/{login}/gists"),
            200,
            json!([{ "id": id, "files": { GIST_FILE: {} } }]),
        );
        self.answers(
            "GET",
            &format!("/gists/{id}"),
            200,
            json!({ "id": id, "files": { GIST_FILE: { "content": content.to_string() } } }),
        );
    }

    /// The friends files sent with `verb`, in order.
    fn written(&self, verb: &str) -> Vec<Value> {
        let requests = self.runtime.block_on(self.server.received_requests());
        requests
            .unwrap()
            .iter()
            .filter(|request| {
                request.method.as_str() == verb && request.url.path().starts_with("/gists")
            })
            .map(|request| {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                let content = body["files"][GIST_FILE]["content"].as_str().unwrap();
                serde_json::from_str(content).unwrap()
            })
            .collect()
    }
}

fn entry(username: &str) -> GistFriendEntry {
    GistFriendEntry {
        username: username.to_owned(),
        mutual: false,
        home_server: None,
    }
}

#[test]
fn a_first_friends_list_is_a_new_public_gist() {
    let github = Server::signed_in_as("newcomer");
    github.answers("GET", "/users/newcomer/gists", 200, json!([]));
    github.mount(
        Mock::given(method("POST"))
            .and(path("/gists"))
            .and(header("Authorization", "Bearer tok"))
            .and(body_partial_json(json!({ "public": true })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "id": "made" })))
            .expect(1),
    );

    gist_storage::write_engine_friends(&[entry("bob")]).unwrap();

    let written = github.written("POST");
    assert_eq!(written[0]["friends"][0]["username"], "bob");
}

#[test]
fn writing_friends_keeps_the_home_servers() {
    let github = Server::signed_in_as("keeper");
    github.has_gist(
        "keeper",
        "g",
        json!({ "home_servers": ["https://home.test"] }),
    );
    github.answers("PATCH", "/gists/g", 200, json!({}));

    gist_storage::write_engine_friends(&[entry("bob")]).unwrap();

    let written = github.written("PATCH");
    assert_eq!(written.len(), 1);
    assert_eq!(written[0]["home_servers"], json!(["https://home.test"]));
    assert_eq!(written[0]["friends"][0]["username"], "bob");
}

#[test]
fn home_servers_are_written_only_when_one_is_public() {
    let github = Server::signed_in_as("mover");
    github.has_gist("mover", "g", json!({ "friends": [{ "username": "bob" }] }));
    github.answers("PATCH", "/gists/g", 200, json!({}));

    gist_storage::set_home_servers(&["localhost:3000".to_owned()]).unwrap();
    assert!(github.written("PATCH").is_empty());

    gist_storage::set_home_servers(&["relay.test/".to_owned()]).unwrap();
    let written = github.written("PATCH");
    assert_eq!(written[0]["home_servers"], json!(["https://relay.test"]));
    assert_eq!(written[0]["friends"][0]["username"], "bob");
}

#[test]
fn a_refusal_of_github_is_an_error() {
    let github = Server::signed_in_as("limited");
    github.answers("GET", "/users/limited/gists", 403, json!({}));

    let why = gist_storage::read_engine_friend_entries("limited").unwrap_err();
    assert!(
        matches!(&why, FriendsError::Api(status) if status.contains("403")),
        "{why:?}"
    );
}

#[test]
fn the_friends_list_says_who_is_mutual_and_who_is_waiting() {
    let github = Server::signed_in_as("me");
    github.has_gist(
        "me",
        "mine",
        json!({ "friends": [{ "username": "bob" }, { "username": "carol" }] }),
    );
    github.has_gist(
        "bob",
        "bobs",
        json!({ "friends": [{ "username": "me" }], "home_servers": ["https://bob.test"] }),
    );
    github.answers("GET", "/users/carol/gists", 200, json!([]));
    // Dan lists me and I do not list Dan.
    github.answers(
        "GET",
        "/gists/public",
        200,
        json!([{ "owner": { "login": "dan" }, "files": { GIST_FILE: {} } }]),
    );
    github.has_gist("dan", "dans", json!({ "friends": [{ "username": "me" }] }));
    github.answers("PATCH", "/gists/mine", 200, json!({}));

    let friends = friends_service::get_friends_list().unwrap();

    let seen: Vec<_> = friends
        .iter()
        .map(|f| (f.username.as_str(), f.relation_status.clone()))
        .collect();
    assert_eq!(
        seen,
        [
            ("bob", RelationStatus::Mutual),
            ("carol", RelationStatus::PendingOutbound),
            ("dan", RelationStatus::PendingInbound),
        ]
    );
    assert_eq!(friends[0].home_server.as_deref(), Some("https://bob.test"));
    // What was found out is kept, so that it is not asked again.
    let written = github.written("PATCH");
    assert_eq!(written.len(), 1);
    assert_eq!(written[0]["friends"][0]["mutual"], true);
    assert_eq!(written[0]["friends"][1]["mutual"], false);
}

#[test]
fn a_friend_request_is_written_and_told_to_the_other_home_server() {
    let server = Server::signed_in_as("asker");
    let home = server.server.uri();
    server.has_gist("asker", "mine", json!({ "home_servers": [home] }));
    server.has_gist(
        "target",
        "theirs",
        json!({ "home_servers": ["https://target.test"] }),
    );
    server.answers("PATCH", "/gists/mine", 200, json!({}));
    server.mount(
        Mock::given(method("POST"))
            .and(path("/api/v1/auth/github"))
            .and(body_partial_json(json!({ "token": "tok" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "server_token": "st" })))
            .expect(1),
    );
    server.mount(
        Mock::given(method("POST"))
            .and(path("/api/v1/notifications/relay"))
            .and(header("Authorization", "Bearer st"))
            .and(body_partial_json(json!({
                "notification_type": "FriendRequest",
                "from_username": "asker",
                "from_home_server": home,
                "target_username": "target",
                "target_home_server": "https://target.test",
            })))
            .respond_with(ResponseTemplate::new(200))
            .expect(1),
    );

    friends_service::send_friend_request("target").unwrap();

    assert_eq!(
        server.written("PATCH")[0]["friends"][0]["username"],
        "target"
    );
}

#[test]
fn asking_someone_already_listed_does_nothing() {
    let github = Server::signed_in_as("again");
    github.has_gist("again", "g", json!({ "friends": [{ "username": "bob" }] }));

    friends_service::send_friend_request("bob").unwrap();

    assert!(github.written("PATCH").is_empty());
}

#[test]
fn whether_a_friend_is_online_is_asked_of_their_home_server() {
    let server = Server::signed_in_as("watcher");
    let home = server.server.uri();
    server.has_gist(
        "watcher",
        "g",
        json!({ "friends": [
            { "username": "up", "home_server": home },
            { "username": "down", "home_server": home },
        ] }),
    );
    server.answers(
        "GET",
        "/api/v1/users/up/online",
        200,
        json!({ "online": true }),
    );
    server.answers(
        "GET",
        "/api/v1/users/down/online",
        500,
        json!({ "online": true }),
    );

    assert!(relay_integration::is_user_online("up"));
    assert!(!relay_integration::is_user_online("down"));
}
