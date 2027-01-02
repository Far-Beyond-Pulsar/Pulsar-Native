//! HTTP admin server with Axum
//!
//! Provides REST API endpoints for session management, health checks,
//! metrics, and WebSocket signaling.

use anyhow::Result;
use axum::{
    extract::{ConnectInfo, MatchedPath, Path, Request, State, WebSocketUpgrade},
    http::{HeaderMap, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
    Router,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing::{error, info};

use crate::auth::AuthService;
use crate::config::Config;
use crate::health::HealthChecker;
use crate::limits::{client_of, Limits};
use crate::metrics::METRICS;
use crate::notifications::{
    GitHubAuthRequest, GitHubAuthResponse, Notification, NotificationStore, NotificationWaits,
    PushNotificationRequest,
};
use crate::rendezvous::{Creation, RendezvousCoordinator};
use crate::session::{self, SessionStore};
use pulsar_multiplayer_core::session::Role;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub auth: Arc<AuthService>,
    pub sessions: Arc<SessionStore>,
    pub health: Arc<HealthChecker>,
    pub rendezvous: Arc<RendezvousCoordinator>,
    pub notifications: Arc<NotificationStore>,
    pub session_limits: Arc<Limits>,
    pub notification_limits: Arc<Limits>,
}

impl AppState {
    fn new(config: Arc<Config>) -> Result<Self> {
        let auth = Arc::new(AuthService::new(&config)?);
        Ok(Self {
            sessions: Arc::new(SessionStore::new(config.clone())),
            health: Arc::new(HealthChecker::new(config.clone())),
            rendezvous: Arc::new(RendezvousCoordinator::new(auth.clone(), (*config).clone())),
            notifications: Arc::new(NotificationStore::new()),
            session_limits: Arc::new(Limits::for_sessions()),
            notification_limits: Arc::new(Limits::for_notifications()),
            auth,
            config,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    pub host_id: String,
    pub metadata: Option<serde_json::Value>,
}

#[derive(derive_more::Debug, Serialize, Deserialize)]
pub struct CreateSessionResponse {
    pub session_id: String,
    #[debug(skip)]
    pub join_token: String,
    pub expires_at: u64,
}

#[derive(derive_more::Debug, Serialize, Deserialize)]
pub struct JoinSessionRequest {
    #[debug(skip)]
    pub join_token: String,
    pub peer_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct JoinSessionResponse {
    pub session_id: String,
    pub peer_id: String,
    pub role: Role,
    pub participant_count: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub error: String,
    pub message: String,
}

impl IntoResponse for ErrorResponse {
    fn into_response(self) -> Response {
        (StatusCode::INTERNAL_SERVER_ERROR, Json(self)).into_response()
    }
}

/// An API failure with the status it is reported under. A bare
/// [`ErrorResponse`] always answers 500; authentication and authorization
/// failures answer 401 and 403 so a client can tell them apart.
pub struct ApiError {
    status: StatusCode,
    body: ErrorResponse,
}

impl ApiError {
    fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            body: ErrorResponse {
                error: "unauthorized".to_string(),
                message: message.into(),
            },
        }
    }

    fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            body: ErrorResponse {
                error: "forbidden".to_string(),
                message: message.into(),
            },
        }
    }
}

/// Too many notifications come from where this request does.
fn too_many_notifications() -> ApiError {
    ApiError {
        status: StatusCode::TOO_MANY_REQUESTS,
        body: ErrorResponse {
            error: "too_many_notifications".to_string(),
            message: "Too many notifications; try again in a minute".to_string(),
        },
    }
}

/// Why a session can't be created now.
fn no_more_sessions(status: StatusCode, message: &str) -> ApiError {
    ApiError {
        status,
        body: ErrorResponse {
            error: "session_creation_failed".to_string(),
            message: message.to_string(),
        },
    }
}

impl From<ErrorResponse> for ApiError {
    fn from(body: ErrorResponse) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            body,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

/// The bearer token of the request's `Authorization` header, if it has one.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|token| !token.is_empty())
}

pub async fn run_server(config: Arc<Config>, shutdown: mpsc::Receiver<()>) -> Result<()> {
    let bind_addr = config.http_bind;

    let state = AppState::new(config)?;
    let clean_up = [
        tokio::spawn(session::garbage_collector_loop(
            state.sessions.clone(),
            state.rendezvous.clone(),
            Duration::from_secs(60),
        )),
        tokio::spawn(state.rendezvous.clone().cleanup_loop()),
    ];

    let app = create_router(state);

    info!("🌐 HTTP server binding to {}", bind_addr);

    // Use stdlib TcpListener to match Python's behavior exactly
    let std_listener = std::net::TcpListener::bind(bind_addr)?;
    std_listener.set_nonblocking(true)?;
    let listener = tokio::net::TcpListener::from_std(std_listener)?;

    info!("🌐 HTTP server ready - accepting connections");

    // The handlers that limit what one address may do need to know it.
    let app = app.into_make_service_with_connect_info::<SocketAddr>();
    let served = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(shutdown))
        .await;
    clean_up.iter().for_each(|task| task.abort());

    Ok(served?)
}

fn create_router(state: AppState) -> Router {
    Router::new()
        // Health and metrics
        .route("/health", get(health_check))
        .route("/health/liveness", get(liveness_check))
        .route("/health/readiness", get(readiness_check))
        .route("/metrics", get(metrics_handler))
        .route("/metrics/json", get(metrics_json_handler))
        // Session management
        .route("/v1/sessions", post(create_session))
        .route("/v1/sessions/{id}/join", post(join_session))
        .route("/v1/sessions/{id}/close", post(close_session))
        .route("/v1/sessions/{id}", get(get_session))
        // WebSocket signaling
        .route("/v1/signaling", get(websocket_handler))
        .route("/ws", get(websocket_handler))
        // GitHub auth & notifications
        .route("/api/v1/auth/github", post(github_auth_handler))
        .route(
            "/api/v1/notifications",
            get(get_notifications).post(notification_waits_handler),
        )
        .route("/api/v1/notifications/sent/{id}", get(sent_notification))
        .route(
            "/api/v1/notifications/relay",
            post(relay_notification_handler),
        )
        .route(
            "/api/v1/notifications/ws",
            get(notifications_websocket_handler),
        )
        .route("/api/v1/users/{username}/online", get(user_online_handler))
        .route_layer(middleware::from_fn(count_requests))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

/// Counts and times each request to a route. The path is the route's, with its
/// `{id}`, so that a caller cannot make new metrics.
async fn count_requests(request: Request, next: Next) -> Response {
    let method = match *request.method() {
        Method::GET => "GET",
        Method::POST => "POST",
        _ => "other",
    };
    let path = request
        .extensions()
        .get::<MatchedPath>()
        .map_or("unmatched", MatchedPath::as_str)
        .to_owned();
    let started = Instant::now();
    let response = next.run(request).await;
    METRICS
        .http_request_duration
        .with_label_values(&[method, &path])
        .observe(started.elapsed().as_secs_f64());
    METRICS
        .http_requests
        .with_label_values(&[method, &path, response.status().as_str()])
        .inc();
    response
}

async fn health_check(State(state): State<AppState>) -> impl IntoResponse {
    let status = state.health.check_health().await;
    Json(status)
}

async fn liveness_check(State(state): State<AppState>) -> impl IntoResponse {
    let status = state.health.liveness_check().await;
    (StatusCode::OK, Json(status))
}

async fn readiness_check(State(state): State<AppState>) -> impl IntoResponse {
    let status = state.health.check_readiness().await;
    match status.status.as_str() {
        "healthy" => (StatusCode::OK, Json(status)),
        "degraded" => (StatusCode::OK, Json(status)),
        _ => (StatusCode::SERVICE_UNAVAILABLE, Json(status)),
    }
}

async fn metrics_handler() -> impl IntoResponse {
    match METRICS.encode() {
        Ok(metrics) => (StatusCode::OK, metrics),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to encode metrics: {}", e),
        ),
    }
}

async fn metrics_json_handler() -> impl IntoResponse {
    match METRICS.as_json() {
        Ok(metrics) => (StatusCode::OK, Json(metrics)),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": format!("Failed to encode metrics: {}", e)})),
        ),
    }
}

async fn create_session(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<CreateSessionRequest>,
) -> Result<Json<CreateSessionResponse>, ApiError> {
    if !state.session_limits.admits(client_of(peer, &headers)) {
        return Err(no_more_sessions(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many new sessions; try again in a minute",
        ));
    }
    if state.sessions.is_full() {
        return Err(no_more_sessions(
            StatusCode::SERVICE_UNAVAILABLE,
            "The relay has as many sessions as it can keep",
        ));
    }
    info!(
        "📝 Received create_session request from host: {}",
        req.host_id
    );

    let metadata = req.metadata.unwrap_or_else(|| serde_json::json!({}));
    info!("🔨 Creating session in session manager...");
    let session = state
        .sessions
        .create_session(req.host_id, metadata)
        .map_err(|e| {
            error!("❌ Session creation failed: {}", e);
            ErrorResponse {
                error: "session_creation_failed".to_string(),
                message: e.to_string(),
            }
        })?;

    info!("✅ Session created with ID: {}", session.id);

    // Generate join token
    info!("🔑 Generating join token for session: {}", session.id);
    let join_token = state
        .auth
        .create_join_token(session.id.clone(), Role::Host, Duration::from_secs(3600))
        .map_err(|e| {
            error!("❌ Token generation failed: {}", e);
            ErrorResponse {
                error: "token_generation_failed".to_string(),
                message: e.to_string(),
            }
        })?;

    info!("✅ Join token generated for session: {}", session.id);
    info!("📤 Sending response to client");

    Ok(Json(CreateSessionResponse {
        session_id: session.id,
        join_token,
        expires_at: session.expires_at,
    }))
}

async fn join_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(req): Json<JoinSessionRequest>,
) -> Result<Json<JoinSessionResponse>, ErrorResponse> {
    info!(
        "👥 Received join_session request - Session: {}, Peer: {}",
        session_id, req.peer_id
    );

    // Verify join token
    info!("🔐 Verifying join token...");
    let token = state.rendezvous.admit(&req.join_token).map_err(|e| {
        error!("❌ Token verification failed: {}", e);
        ErrorResponse {
            error: "invalid_token".to_string(),
            message: e.to_string(),
        }
    })?;
    let (verified_session_id, role) = (token.session_id, token.role);

    info!(
        "✅ Token verified - Session: {}, Role: {:?}",
        verified_session_id, role
    );

    if verified_session_id != session_id {
        error!(
            "❌ Session ID mismatch - Token: {}, Requested: {}",
            verified_session_id, session_id
        );
        return Err(ErrorResponse {
            error: "session_mismatch".to_string(),
            message: "Token session ID does not match".to_string(),
        });
    }

    // Join session
    info!("🚪 Joining session: {}", session_id);
    let session = state
        .sessions
        .join_session(&session_id, req.peer_id.clone(), role.clone())
        .map_err(|e| {
            error!("❌ Failed to join session: {}", e);
            ErrorResponse {
                error: "join_failed".to_string(),
                message: e.to_string(),
            }
        })?;

    info!(
        "✅ Peer {} joined session {} - Total participants: {}",
        req.peer_id,
        session_id,
        session.participants.len()
    );

    Ok(Json(JoinSessionResponse {
        session_id: session.id,
        peer_id: req.peer_id,
        role,
        participant_count: session.participants.len(),
    }))
}

async fn close_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    // Only the host closes a session: the request carries the host join
    // token the relay issued for it.
    let token = bearer_token(&headers)
        .ok_or_else(|| ApiError::unauthorized("the session's host join token is required"))?;
    let token = state
        .rendezvous
        .admit(token)
        .map_err(|e| ApiError::unauthorized(e.to_string()))?;
    if token.session_id != session_id || token.role != Role::Host {
        return Err(ApiError::forbidden("only the session's host may close it"));
    }

    state
        .sessions
        .close_session(&session_id, "user_requested")
        .map_err(|e| ErrorResponse {
            error: "close_failed".to_string(),
            message: e.to_string(),
        })?;
    // Its join token is good for as long as it goes on.
    state
        .rendezvous
        .close_session(&session_id)
        .map_err(|e| ErrorResponse {
            error: "close_failed".to_string(),
            message: e.to_string(),
        })?;

    Ok(StatusCode::NO_CONTENT)
}

async fn get_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Result<Json<serde_json::Value>, ErrorResponse> {
    let session = state
        .sessions
        .get_session(&session_id)
        .ok_or_else(|| ErrorResponse {
            error: "not_found".to_string(),
            message: "Session not found".to_string(),
        })?;

    let mut value = serde_json::to_value(session).map_err(|error| {
        tracing::error!(%error, "Failed to serialize session");
        ErrorResponse {
            error: "internal_error".to_string(),
            message: "Failed to serialize session".to_string(),
        }
    })?;
    if let Some(fields) = value.as_object_mut() {
        // The session key authenticates the session's traffic; it is never a
        // response field, least of all on an endpoint anyone can call.
        fields.remove("session_key");
    }
    Ok(Json(value))
}

async fn websocket_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let creation = Creation {
        limits: state.session_limits.clone(),
        client: client_of(peer, &headers),
    };
    // Delegate to the rendezvous coordinator
    RendezvousCoordinator::handle_websocket(state.rendezvous.clone(), ws, creation).await
}

async fn shutdown_signal(mut shutdown: mpsc::Receiver<()>) {
    shutdown.recv().await;
    info!("🛑 HTTP server shutdown signal received");
}

// ── GitHub Auth & Notification Handlers ─────────────────────

async fn github_auth_handler(
    State(state): State<AppState>,
    Json(req): Json<GitHubAuthRequest>,
) -> Result<Json<GitHubAuthResponse>, ErrorResponse> {
    info!("🔐 GitHub auth request received");

    let (github_login, github_id) = state
        .notifications
        .verify_github_token(&req.token)
        .await
        .map_err(|e| ErrorResponse {
            error: "auth_failed".to_string(),
            message: e.to_string(),
        })?;

    // Issue a short-lived server JWT for subsequent API calls
    let server_token = state
        .auth
        .create_token(
            github_login.clone(),
            "auth".to_string(),
            pulsar_multiplayer_core::session::Role::Editor,
            std::time::Duration::from_secs(3600),
        )
        .map_err(|e| ErrorResponse {
            error: "token_creation_failed".to_string(),
            message: e.to_string(),
        })?;

    info!("✅ GitHub auth successful for {}", github_login);

    Ok(Json(GitHubAuthResponse {
        github_login,
        github_id,
        server_token,
    }))
}

async fn get_notifications(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Vec<Notification>>, ApiError> {
    // Reading a queue empties it, so a caller reads their own only: the
    // user is the subject of the server token `/api/v1/auth/github` issued,
    // never a query parameter.
    let token = bearer_token(&headers).ok_or_else(|| {
        ApiError::unauthorized("a server token from /api/v1/auth/github is required")
    })?;
    let claims = state
        .auth
        .verify_token(token)
        .map_err(|e| ApiError::unauthorized(e.to_string()))?;
    let username = claims.sub;
    if let Some(requested) = params.get("username") {
        if requested != &username {
            return Err(ApiError::forbidden("the username does not match the token"));
        }
    }

    if !state.notifications.is_user_verified(&username) {
        return Err(ErrorResponse {
            error: "unverified_user".to_string(),
            message: "User must authenticate via /api/v1/auth/github first".to_string(),
        }
        .into());
    }

    let notes = state.notifications.take_notifications(&username);
    info!(
        "📬 Returning {} notifications for {}",
        notes.len(),
        username
    );
    Ok(Json(notes))
}

/// Another relay says that a notification waits at the sender's home server.
/// Anybody may say so: only what that server then answers is delivered.
async fn notification_waits_handler(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(waits): Json<NotificationWaits>,
) -> Result<StatusCode, ApiError> {
    if !state.notification_limits.admits(client_of(peer, &headers)) {
        return Err(too_many_notifications());
    }
    if let Err(error) = state.notifications.fetch_notification(&waits).await {
        // Why stays in the log: it would tell which hosts answer.
        info!("A notification was not fetched: {error:#}");
        return Err(ApiError::forbidden(
            "the sender's home server does not have this notification",
        ));
    }
    Ok(StatusCode::ACCEPTED)
}

/// A notification on its way to the relay that asks: only that was told the id.
async fn sent_notification(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Notification>, StatusCode> {
    let sent = state.notifications.sent(&id);
    sent.map(Json).ok_or(StatusCode::NOT_FOUND)
}

async fn relay_notification_handler(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<PushNotificationRequest>,
) -> Result<StatusCode, ApiError> {
    // The relay posts to another server on behalf of its own authenticated
    // users, and only as them. Without this anyone could make it send a
    // request anywhere, as anyone.
    let token = bearer_token(&headers).ok_or_else(|| {
        ApiError::unauthorized("a server token from /api/v1/auth/github is required")
    })?;
    let claims = state
        .auth
        .verify_token(token)
        .map_err(|e| ApiError::unauthorized(e.to_string()))?;
    if claims.sub != req.from_username {
        return Err(ApiError::forbidden(
            "from_username does not match the token",
        ));
    }
    if !state.notification_limits.admits(client_of(peer, &headers)) {
        return Err(too_many_notifications());
    }

    info!(
        "🔄 Relaying notification from {} to {} at {}",
        req.from_username, req.target_username, req.target_home_server
    );

    state
        .notifications
        .relay_notification(&req)
        .await
        .map_err(|e| ErrorResponse {
            error: "relay_failed".to_string(),
            message: e.to_string(),
        })?;

    info!("✅ Notification relayed successfully");
    Ok(StatusCode::ACCEPTED)
}

/// The longest message taken from a client of the notification socket.
const NOTIFICATION_MESSAGE_LIMIT: usize = 64 * 1024;

async fn notifications_websocket_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> impl IntoResponse {
    // A client sends its token and then only pings.
    ws.max_message_size(NOTIFICATION_MESSAGE_LIMIT)
        .max_frame_size(NOTIFICATION_MESSAGE_LIMIT)
        .on_upgrade(move |socket| state.notifications.handle_websocket(socket))
}

async fn user_online_handler(
    Path(username): Path<String>,
    State(state): State<AppState>,
) -> Json<serde_json::Value> {
    let online = state.notifications.is_user_online(&username);
    info!("👤 online check: {} -> {}", username, online);
    Json(serde_json::json!({ "username": username, "online": online }))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn create(state: &AppState, from: [u8; 4]) -> StatusCode {
        let request = CreateSessionRequest {
            host_id: "host".into(),
            metadata: None,
        };
        create_session(
            State(state.clone()),
            ConnectInfo(SocketAddr::from((from, 1))),
            HeaderMap::new(),
            Json(request),
        )
        .await
        .map_or_else(|refused| refused.status, |_| StatusCode::OK)
    }

    #[tokio::test]
    async fn sessions_are_created_only_so_often() {
        let state = AppState::new(Arc::new(Config::default())).unwrap();
        for _ in 0..10 {
            assert_eq!(create(&state, [198, 51, 100, 7]).await, StatusCode::OK);
        }
        let refused = create(&state, [198, 51, 100, 7]).await;
        assert_eq!(refused, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(create(&state, [198, 51, 100, 8]).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_relay_keeps_only_so_many_sessions() {
        let config = Config {
            max_sessions: 2,
            ..Config::default()
        };
        let state = AppState::new(Arc::new(config)).unwrap();
        for last in 1..3 {
            assert_eq!(create(&state, [198, 51, 100, last]).await, StatusCode::OK);
        }
        let refused = create(&state, [198, 51, 100, 3]).await;
        assert_eq!(refused, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(state.sessions.session_count(), 2);
    }

    /// A relay on this machine that takes others on this machine for public ones.
    async fn relay() -> (AppState, String) {
        crate::init_test_crypto();
        let mut state = AppState::new(Arc::new(Config::default())).unwrap();
        let mut store = NotificationStore::new();
        store.home_server = |url| Ok(reqwest::Url::parse(url)?);
        state.notifications = Arc::new(store);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let app = create_router(state.clone());
        let app = app.into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await });
        (state, address)
    }

    #[tokio::test]
    async fn requests_are_counted_and_timed_by_route() {
        let (_state, address) = relay().await;
        let url = format!("{address}/v1/sessions/no-such-session");
        reqwest::get(url).await.unwrap();
        let path = "/v1/sessions/{id}";
        let timed = METRICS
            .http_request_duration
            .with_label_values(&["GET", path]);
        assert!(timed.get_sample_count() > 0);
        let text = METRICS.encode().unwrap();
        assert!(
            text.contains("pulsar_http_requests_total{method=\"GET\",path=\"/v1/sessions/{id}\"")
        );
    }

    async fn post(url: String, token: Option<&str>, body: serde_json::Value) -> StatusCode {
        let request = reqwest::Client::new().post(url).json(&body);
        let request = match token {
            Some(token) => request.bearer_auth(token),
            None => request,
        };
        request.send().await.unwrap().status()
    }

    fn token_of(state: &AppState, person: &str) -> String {
        let hour = Duration::from_secs(3600);
        let token = state
            .auth
            .create_token(person.into(), "auth".into(), Role::Editor, hour);
        token.unwrap()
    }

    /// GitHub, as far as the relay asks it: one person's token.
    async fn github() -> String {
        async fn user(headers: HeaderMap) -> Result<Json<serde_json::Value>, StatusCode> {
            match bearer_token(&headers) {
                Some("anns-token") => Ok(Json(serde_json::json!({ "login": "ann", "id": 7 }))),
                _ => Err(StatusCode::UNAUTHORIZED),
            }
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().route("/user", get(user));
        tokio::spawn(async move { axum::serve(listener, app).await });
        address
    }

    #[tokio::test]
    async fn people_read_their_own_notifications_once_github_knows_them() {
        crate::init_test_crypto();
        let mut state = AppState::new(Arc::new(Config::default())).unwrap();
        let mut store = NotificationStore::new();
        store.github = github().await;
        state.notifications = Arc::new(store);

        let sign_in = |token: &str| {
            let request = GitHubAuthRequest {
                token: token.to_owned(),
            };
            github_auth_handler(State(state.clone()), Json(request))
        };
        let read = |token: Option<&str>, username: Option<&str>| {
            let mut headers = HeaderMap::new();
            if let Some(token) = token {
                let bearer = format!("Bearer {token}").parse().unwrap();
                headers.insert(axum::http::header::AUTHORIZATION, bearer);
            }
            let username = username.map(|name| ("username".to_owned(), name.to_owned()));
            let query = axum::extract::Query(username.into_iter().collect());
            get_notifications(State(state.clone()), headers, query)
        };

        assert!(sign_in("another-token").await.is_err());
        let own = token_of(&state, "ann");
        assert!(read(Some(&own), None).await.is_err(), "not signed in yet");

        let Ok(Json(signed_in)) = sign_in("anns-token").await else {
            panic!("GitHub knows the token");
        };
        assert_eq!((&*signed_in.github_login, signed_in.github_id), ("ann", 7));
        let token = signed_in.server_token;
        assert_eq!(state.auth.verify_token(&token).unwrap().sub, "ann");

        let note = |to: &str| Notification {
            id: to.into(),
            notification_type: crate::notifications::NotificationType::FriendRequest,
            from_username: "carol".into(),
            to_username: to.into(),
            from_home_server: None,
            message: String::new(),
            created_at: 0,
        };
        state.notifications.push_notification(note("ann"));
        state.notifications.push_notification(note("bob"));
        for (token, username, status) in [
            (None, None, 401),
            (Some("nonsense"), None, 401),
            (Some(token.as_str()), Some("bob"), 403),
        ] {
            let Err(refused) = read(token, username).await else {
                panic!("{token:?} reads the notifications of {username:?}");
            };
            assert_eq!(refused.status, status);
        }
        let Ok(Json(notes)) = read(Some(&token), Some("ann")).await else {
            panic!("ann may read what is theirs");
        };
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].to_username, "ann");
        assert_eq!(state.notifications.take_notifications("bob").len(), 1);
    }

    fn invite(from: &str, home: &str, target_home: &str) -> serde_json::Value {
        serde_json::json!({
            "notification_type": "SessionInvite",
            "from_username": from,
            "from_home_server": home,
            "target_username": "bob",
            "target_home_server": target_home,
        })
    }

    #[tokio::test]
    async fn a_notification_reaches_the_home_server_of_a_friend() {
        let (ann, ann_home) = relay().await;
        let (bob, bob_home) = relay().await;
        let relay = format!("{ann_home}/api/v1/notifications/relay");
        let token = token_of(&ann, "ann");
        let body = invite("ann", &ann_home, &bob_home);

        assert_eq!(post(relay.clone(), Some(&token), body).await, 202);
        let got = bob.notifications.take_notifications("bob");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].from_username, "ann");
        assert_eq!(got[0].from_home_server.as_ref(), Some(&ann_home));
        assert_eq!(got[0].message, "ann wants to start a session with you");
        assert!(ann.notifications.sent(&got[0].id).is_none(), "it arrived");

        // To somebody at the same server.
        let body = invite("ann", &ann_home, &format!("{ann_home}/"));
        assert_eq!(post(relay, Some(&token), body).await, 202);
        assert_eq!(ann.notifications.take_notifications("bob").len(), 1);
    }

    #[tokio::test]
    async fn only_what_the_home_server_has_is_delivered() {
        let (ann, ann_home) = relay().await;
        let (bob, bob_home) = relay().await;
        let to_bob = format!("{bob_home}/api/v1/notifications");

        // The whole notification, or an id its home server never gave.
        let whole = serde_json::json!({
            "id": "1", "notification_type": "FriendRequest", "from_username": "ann",
            "to_username": "bob", "from_home_server": ann_home, "message": "", "created_at": 0,
        });
        assert_eq!(post(to_bob.clone(), None, whole).await, 403);
        let id = uuid::Uuid::new_v4().to_string();
        let waits = serde_json::json!({ "id": id, "from_home_server": ann_home });
        assert_eq!(post(to_bob, None, waits).await, 403);

        // Somebody else's name, or none, at the home server.
        let relay = format!("{ann_home}/api/v1/notifications/relay");
        let body = invite("ann", &ann_home, &bob_home);
        let token = token_of(&ann, "carol");
        assert_eq!(post(relay.clone(), Some(&token), body.clone()).await, 403);
        assert_eq!(post(relay, None, body).await, 401);
        assert!(bob.notifications.take_notifications("bob").is_empty());
    }

    #[tokio::test]
    async fn the_notification_socket_takes_no_long_message() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (_state, address) = relay().await;
        let host = address.trim_start_matches("http://");
        let mut socket = tokio::net::TcpStream::connect(host).await.unwrap();
        let upgrade = format!(
            "GET /api/v1/notifications/ws HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\n\
             Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        );
        socket.write_all(upgrade.as_bytes()).await.unwrap();
        let mut reply = Vec::new();
        while !reply.ends_with(b"\r\n\r\n") {
            reply.push(socket.read_u8().await.unwrap());
        }
        assert!(reply.starts_with(b"HTTP/1.1 101"));

        // The head of a masked text frame that claims a megabyte.
        let mut frame = vec![0x81, 0xff];
        frame.extend((1u64 << 20).to_be_bytes());
        frame.extend([0; 4]);
        socket.write_all(&frame).await.unwrap();
        let mut rest = Vec::new();
        let closed = std::time::Duration::from_secs(5);
        tokio::time::timeout(closed, socket.read_to_end(&mut rest))
            .await
            .expect("the relay closes the connection")
            .ok();
    }
}
