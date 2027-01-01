//! The session's MCP tools: host, join, status, and the join's choices. Every
//! tool works on the project this editor has open.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_fs::sync::{Preview, SyncMode};
use engine_fs::sync_plan::{Action, Choice};
use engine_fs::sync_status::{store_handle, SyncCommand};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde_json::{json, Value};

use crate::{prefs, Config, LinkState, Session, Via};

/// How long `session_host` and `session_join` wait for the session to settle.
const SETTLE: Duration = Duration::from_secs(20);

fn arguments(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| json!({}))
}

fn root() -> Result<PathBuf, String> {
    engine_state::get_project_path()
        .map(PathBuf::from)
        .ok_or_else(|| "no project is open".to_string())
}

fn config(args: &Value, via: Via) -> Result<Config, String> {
    let name = args["name"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(prefs::display_name);
    let color = prefs::color(&name);
    let mode = match args["mode"].as_str() {
        None => None,
        Some("authority_law") => Some(SyncMode::AuthorityLaw),
        Some("merge") => Some(SyncMode::Merge),
        Some(other) => return Err(format!("unknown mode '{other}': authority_law or merge")),
    };
    Ok(Config {
        root: root()?,
        via,
        token: args["token"].as_str().unwrap_or_default().to_string(),
        name,
        color,
        mode,
        store: store_handle(),
    })
}

/// The session as a tool reports it. The join token is left out: it lets
/// someone into the project, and the host reads it in the Collaboration window.
pub(crate) fn report(session: Option<&Arc<Session>>) -> Value {
    let store = store_handle();
    let progress = store.progress();
    let mut out = json!({
        "in_session": session.is_some(),
        "may_edit": store.may_edit(),
        "sync": {
            "phase": format!("{:?}", progress.phase),
            "files_done": progress.files_done,
            "files_total": progress.files_total,
            "bytes_done": progress.bytes_done,
            "bytes_total": progress.bytes_total,
            "pending_uploads": progress.pending_uploads,
            "conflicts": progress.conflicts,
            "review": progress.review,
            "failures": progress.failures,
        },
    });
    if let Some(plan) = store.plan() {
        let preview = Preview::of(&plan);
        let conflicts: Vec<&str> = plan
            .steps
            .iter()
            .filter(|s| matches!(s.action, Action::Conflict(_)))
            .map(|s| s.path.as_str())
            .collect();
        out["plan"] = json!({
            "replaced": preview.replaced,
            "removed": preview.removed,
            "added": preview.added,
            "sent": preview.sent,
            "conflicts": conflicts,
        });
    }
    let Some(session) = session else { return out };
    let status = session.status();
    out["role"] = json!(if status.host { "host" } else { "participant" });
    out["link"] = json!(format!("{:?}", status.link));
    out["endpoint"] = json!(status.endpoint);
    if status.host {
        out["newcomers_view_only"] = json!(status.newcomers_view_only);
    }
    out["me"] = json!(status.me);
    out["people"] = json!(status.people);
    out["error"] = json!(status.error);
    out["sync_mode"] = json!(engine_fs::sync::mode(session.root()).map(|m| format!("{m:?}")));
    out["levels"] = session
        .open_levels()
        .into_iter()
        .map(|(path, (authority, members))| json!({"path": path, "authority": authority, "members": members}))
        .collect();
    out
}

fn answer(session: &Arc<Session>) -> ToolResult {
    let status = session.status();
    if status.link == LinkState::Failed {
        let why = status
            .error
            .unwrap_or_else(|| "the session failed".to_string());
        crate::leave();
        return ToolResult::error(why);
    }
    ToolResult::json(&report(Some(session)))
}

fn settle(session: &Arc<Session>, done: impl Fn() -> bool) {
    let deadline = Instant::now() + SETTLE;
    while Instant::now() < deadline && !done() && session.status().link != LinkState::Failed {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn session_status(_: &str) -> ToolResult {
    ToolResult::json(&report(crate::current().as_ref()))
}

fn session_host(text: &str) -> ToolResult {
    let args = arguments(text);
    let port = args["port"].as_u64().unwrap_or(7777);
    let Ok(port) = u16::try_from(port) else {
        return ToolResult::error("port must be 0 to 65535");
    };
    let started = config(
        &args,
        Via::Direct {
            port,
            address: String::new(),
        },
    )
    .and_then(crate::host);
    match started {
        Ok(session) => {
            let view_only = args["newcomers_view_only"].as_bool().unwrap_or(false);
            session.set_newcomers_view_only(view_only);
            settle(&session, || {
                let status = session.status();
                status.sync_open && status.newcomers_view_only == view_only
            });
            answer(&session)
        }
        Err(error) => ToolResult::error(error),
    }
}

fn session_join(text: &str) -> ToolResult {
    let args = arguments(text);
    let address = args["address"].as_str().unwrap_or_default().to_string();
    if args["token"].as_str().unwrap_or_default().is_empty() {
        return ToolResult::error("`token` is required: the host's join token");
    }
    let started = config(&args, Via::Direct { port: 0, address }).and_then(crate::join);
    match started {
        Ok(session) => {
            let store = session.store().clone();
            settle(&session, || {
                use engine_fs::sync_status::SessionPhase::{AwaitingAccept, Failed, Ready};
                let status = session.status();
                status.link == LinkState::Connected
                    && matches!(store.progress().phase, Ready | AwaitingAccept | Failed)
            });
            answer(&session)
        }
        Err(error) => ToolResult::error(error),
    }
}

fn session_leave(_: &str) -> ToolResult {
    ToolResult::json(&json!({ "left": crate::leave() }))
}

fn session_sync_mode(text: &str) -> ToolResult {
    let args = arguments(text);
    let mode = match args["mode"].as_str() {
        Some("authority_law") => SyncMode::AuthorityLaw,
        Some("merge") => SyncMode::Merge,
        _ => return ToolResult::error("`mode` is required: authority_law or merge"),
    };
    let root = match root() {
        Ok(root) => root,
        Err(error) => return ToolResult::error(error),
    };
    if let Err(error) = engine_fs::sync::set_mode(&root, mode) {
        return ToolResult::error(format!("could not store the sync mode: {error}"));
    }
    ToolResult::json(&report(crate::current().as_ref()))
}

fn session_resolve(text: &str) -> ToolResult {
    let args = arguments(text);
    let path = args["path"].as_str().map(str::to_string);
    let choice = match args["choice"].as_str() {
        None => None,
        Some("mine") => Some(Choice::Mine),
        Some("theirs") => Some(Choice::Theirs),
        Some("newer") => Some(Choice::Newer),
        Some("older") => Some(Choice::Older),
        Some(other) => return ToolResult::error(format!("unknown choice '{other}'")),
    };
    let store = store_handle();
    if let Some(choice) = choice {
        store.send(SyncCommand::Choose { path, choice });
    }
    if args["accept"].as_bool().unwrap_or(false) {
        store.send(SyncCommand::Accept);
    }
    std::thread::sleep(Duration::from_millis(500));
    ToolResult::json(&report(crate::current().as_ref()))
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "session_status",
        title: "Editing session status",
        description: "Where this editor's project-wide editing session stands: role, connection, participants (and whether each may only look: view_only), file sync phase and progress, whether the project may be edited (may_edit), open levels and who holds them, and, while a join is being reviewed, the plan. The join token is not included.",
        input_schema: r#"{"type":"object","properties":{},"required":[]}"#,
        annotations: Annotations::READ_ONLY,
        call: session_status,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "session_host",
        title: "Host an editing session",
        description: "Host a project-wide editing session on the open project. This editor's files become the authority's. Returns the status without the join token: the person reads it in the Collaboration window (shown there as the password) and gives it to participants, with the address of this machine and the port.",
        input_schema: r#"{"type":"object","properties":{"port":{"type":"integer","description":"TCP and UDP port to listen on (default 7777; 0 picks one)."},"token":{"type":"string","description":"The join token; empty makes one."},"name":{"type":"string","description":"Name shown to others (default: the Editor Settings display name)."},"newcomers_view_only":{"type":"boolean","description":"Those who join may look at the project but not change it, until the host allows each (default false)."}},"required":[]}"#,
        annotations: Annotations::WRITES,
        call: session_host,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "session_join",
        title: "Join an editing session",
        description: "Join a host's session with the open project copy. File sync starts according to the sync mode: authority_law replaces differing local files with the host's (the replaced ones are kept in .pulsar/trash), merge asks about conflicts. With no mode stored and none given, nothing changes until session_sync_mode chooses one. The project cannot be edited until the sync is Ready.",
        input_schema: r#"{"type":"object","properties":{"address":{"type":"string","description":"The host's address:port."},"token":{"type":"string","description":"The host's join token."},"mode":{"type":"string","enum":["authority_law","merge"],"description":"Sync mode, stored with this copy."},"name":{"type":"string","description":"Name shown to others."}},"required":["address","token"]}"#,
        annotations: Annotations::DESTRUCTIVE,
        call: session_join,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "session_leave",
        title: "Leave the editing session",
        description: "Leave the session, or stop hosting it. A participant's copy stays read-only until it joins again or participation is forgotten in Project Settings.",
        input_schema: r#"{"type":"object","properties":{},"required":[]}"#,
        annotations: Annotations::WRITES_IDEMPOTENT,
        call: session_leave,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "session_sync_mode",
        title: "Choose the session sync mode",
        description: "Store how this copy is brought up to date (authority_law or merge) and start the sync of a session that was waiting for it.",
        input_schema: r#"{"type":"object","properties":{"mode":{"type":"string","enum":["authority_law","merge"],"description":"authority_law: the host's files win. merge: review conflicts."}},"required":["mode"]}"#,
        annotations: Annotations::DESTRUCTIVE,
        call: session_sync_mode,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "session_resolve",
        title: "Settle session conflicts",
        description: "Settle a sync conflict (one path, or all when omitted) as mine, theirs, newer or older, and with accept=true carry out a reviewed join plan. Accept is ignored while conflicts remain.",
        input_schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"Project-relative path; omit for every conflict."},"choice":{"type":"string","enum":["mine","theirs","newer","older"],"description":"Which side to keep."},"accept":{"type":"boolean","description":"Carry out the plan."}},"required":[]}"#,
        annotations: Annotations::DESTRUCTIVE,
        call: session_resolve,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hosts_report_leaves_the_join_token_out() {
        let project = tempfile::tempdir().expect("a temporary project");
        let session = Session::host(Config {
            root: project.path().to_path_buf(),
            via: Via::Direct {
                port: 0,
                address: String::new(),
            },
            token: "the-join-token".into(),
            name: "Host".into(),
            color: 0,
            mode: None,
            store: Arc::default(),
        })
        .expect("hosting on a free port");
        assert_eq!(session.status().token, "the-join-token");

        let out = report(Some(&session));
        assert_eq!(out["role"], "host");
        assert!(out.get("token").is_none(), "{out}");
        assert!(!out.to_string().contains("the-join-token"), "{out}");
        session.stop_and_wait();
    }
}
