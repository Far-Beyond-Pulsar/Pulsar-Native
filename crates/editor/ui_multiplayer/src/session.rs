//! Starting the project session from this window: the open project, the
//! person's name and colour and the engine's status store.

use std::path::PathBuf;
use std::sync::Arc;

use project_session::{Config, Identity, LinkState, Session, Via};

/// The open project's folder, or why a session cannot start.
pub(crate) fn project_root() -> Result<PathBuf, String> {
    engine_state::get_project_path()
        .map(PathBuf::from)
        .ok_or_else(|| "Open a project first".to_string())
}

/// Fails when a session is already running (a failed one is replaced).
pub(crate) fn ensure_free() -> Result<(), String> {
    match project_session::current() {
        Some(session) if session.status().link != LinkState::Failed => {
            Err("A session is already running; leave it first".to_string())
        }
        _ => Ok(()),
    }
}

/// Host or join the project session over `via`.
pub(crate) fn start(host: bool, via: Via, token: String) -> Result<Arc<Session>, String> {
    let name = project_session::prefs::display_name();
    let color = project_session::prefs::color(&name);
    // A relay session already shows everyone each other's account; a direct
    // one shares none.
    let identity = match via {
        Via::Relay(_) => engine_state::EngineContext::global()
            .and_then(|engine| engine.auth_profile())
            .map(|profile| Identity {
                login: Some(profile.login),
                avatar_url: profile.avatar_url,
            })
            .unwrap_or_default(),
        Via::Direct { .. } => Identity::default(),
    };
    let config = Config {
        root: project_root()?,
        via,
        token,
        name,
        color,
        identity,
        mode: None,
        store: engine_fs::sync_status::store_handle(),
    };
    if host {
        project_session::host(config)
    } else {
        project_session::join(config)
    }
}

/// Host a direct session. An empty password makes a new token.
pub(crate) fn host_direct(port: &str, password: &str) -> Result<(), String> {
    let port = crate::session_logic::parse_port(port)?;
    let token = match password.trim() {
        "" => project_session::new_token(),
        password => password.to_string(),
    };
    let via = Via::Direct {
        port,
        address: String::new(),
    };
    start(true, via, token).map(|_| ())
}

/// Join a direct session at `address:port`.
pub(crate) fn join_direct(address: &str, password: &str) -> Result<(), String> {
    let (address, password) = crate::session_logic::validate_direct_join(address, password)?;
    let via = Via::Direct { port: 0, address };
    start(false, via, password).map(|_| ())
}

/// The screen where a participant chooses how this copy is synced and reviews
/// what a join changes.
pub fn open_sync_review(session: &Arc<Session>, cx: &mut gpui::App) {
    let status = session.status();
    let you = status.people.iter().find(|p| p.id == status.me);
    let identity = ui_session_sync::SessionIdentity {
        project: session
            .root()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        host: status
            .people
            .iter()
            .find(|p| p.id == 0)
            .map(|p| p.name.clone())
            .unwrap_or_default(),
        you: you.map(|p| p.name.clone()).unwrap_or_default(),
        you_color: you.map(|p| p.color).unwrap_or_default(),
    };
    let backend = ui_session_sync::StoreBackend::new(
        session.store().clone(),
        identity,
        session.root().to_path_buf(),
        || {
            project_session::leave();
        },
    );
    ui_session_sync::open_join_window(Arc::new(backend), cx);
}
