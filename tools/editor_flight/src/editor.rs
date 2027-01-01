//! The editor as a child process, and its MCP server.

use crate::Result;
use serde_json::{json, Value};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How often a starting editor is asked whether it is ready.
const POLL: Duration = Duration::from_millis(500);

/// An editor with a level open. Closed when dropped.
pub struct Editor {
    process: Child,
    server: Server,
}

/// Where a server answers, and the token it wants.
pub struct Server {
    pub url: String,
    pub token: String,
}

impl Server {
    /// Call `tool` and return its structured result; its own failure is an
    /// error with its text. Waits as long as the tool runs: a flight has its
    /// own limit.
    pub fn call(&self, tool: &str, arguments: Value) -> Result<Value> {
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        });
        let answer: Value = ureq::post(&self.url)
            .header("Authorization", &format!("Bearer {}", self.token))
            .send_json(request)
            .map_err(|e| format!("{tool}: {e}"))?
            .body_mut()
            .read_json()
            .map_err(|e| format!("{tool}: {e}"))?;
        if let Some(error) = answer["error"]["message"].as_str() {
            return Err(format!("{tool}: {error}").into());
        }
        let result = &answer["result"];
        if result["isError"] == true {
            let text = result["content"][0]["text"].as_str();
            return Err(format!("{tool}: {}", text.unwrap_or("it failed")).into());
        }
        Ok(result["structuredContent"].clone())
    }
}

impl Editor {
    /// Start `program` on `project`'s `level` (absolute paths) and wait, for
    /// `limit` at most, until the level is loaded and its viewport draws. It keeps its own `engine.log`; what it prints
    /// as an error shows here.
    pub fn start(program: &Path, project: &Path, level: &Path, limit: Duration) -> Result<Self> {
        let process = Command::new(program)
            .arg("--project-path")
            .arg(project)
            .arg("--level")
            .arg(level)
            .arg("--skip-compatibility-notice")
            // The flight names the project to open.
            .arg("--trust-project")
            .env("PULSAR_MCP", "1")
            // Any free port: another editor may have the default one.
            .env("PULSAR_MCP_PORT", "0")
            .env("PULSAR_BACKGROUND_WINDOWS", "1")
            // It draws with the shaders it was built with, whatever happens
            // to the checkout during the flight.
            .env("HELIO_SHADER_HOT_RELOAD", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", program.display()))?;
        // From here on dropping `editor` closes it.
        let mut editor = Self {
            process,
            server: Server {
                url: String::new(),
                token: String::new(),
            },
        };
        let deadline = Instant::now() + limit;
        let pid = editor.process.id();
        editor.server = editor.until(deadline, "its MCP server did not start", |_| {
            pulsar_mcp::list_endpoints()
                .into_iter()
                .find(|endpoint| endpoint.pid == pid)
                .map(|endpoint| Server {
                    url: endpoint.url,
                    token: endpoint.token,
                })
                .ok_or_else(|| "no endpoint file".into())
        })?;
        editor.until(deadline, "its level did not open", |editor| {
            // Named, so an editor still loading it does not answer for it.
            let level = json!({ "file_path": level.display().to_string() });
            editor.call("level_editor_get_camera", level)
        })?;
        Ok(editor)
    }

    pub fn call(&self, tool: &str, arguments: Value) -> Result<Value> {
        self.server.call(tool, arguments)
    }

    /// Start Play on `level` and wait, for `limit` at most, until the game
    /// runs.
    pub fn play(&mut self, level: &Path, limit: Duration) -> Result<()> {
        let level = level.display().to_string();
        self.call(
            "level_editor_play_control",
            json!({ "file_path": level, "action": "play" }),
        )?;
        let failed = self.until(Instant::now() + limit, "the game did not start", |editor| {
            let scene = editor.call("level_editor_query_scene", json!({ "file_path": level }))?;
            play_state(&scene["play"])
        })?;
        match failed {
            None => Ok(()),
            Some(error) => Err(format!("Play failed: {error}").into()),
        }
    }

    /// Stop the game on `level`.
    pub fn stop(&self, level: &Path) -> Result<()> {
        let level = level.display().to_string();
        self.call(
            "level_editor_play_control",
            json!({ "file_path": level, "action": "stop" }),
        )?;
        Ok(())
    }

    /// `ask` until it answers; at `deadline`, or once the editor is gone, an
    /// error that says what was awaited and the last reason.
    fn until<T>(
        &mut self,
        deadline: Instant,
        awaited: &str,
        ask: impl Fn(&Self) -> Result<T>,
    ) -> Result<T> {
        loop {
            let reason = match ask(self) {
                Ok(answer) => return Ok(answer),
                Err(reason) => reason,
            };
            if let Some(status) = self.process.try_wait()? {
                return Err(format!("the editor closed ({status}); see its engine.log").into());
            }
            if Instant::now() >= deadline {
                return Err(format!("{awaited} in time: {reason}").into());
            }
            std::thread::sleep(POLL);
        }
    }
}

/// What `level_editor_query_scene` says of Play: running (`None`), failed
/// (`Some`), or not there yet (an error, to ask again).
fn play_state(play: &Value) -> Result<Option<String>> {
    if let Some(error) = play["last_error"].as_str() {
        Ok(Some(error.to_owned()))
    } else if play["running"] == true && play["building"] != true {
        Ok(None)
    } else {
        Err("it is not running yet".into())
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        // It holds nothing to save: only its viewport's camera moved.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_mcp::{Annotations, McpConfig, McpServer, McpToolRegistration, ToolResult};

    fn half(arguments: &str) -> ToolResult {
        let arguments: Value = serde_json::from_str(arguments).unwrap_or_default();
        match arguments["of"].as_f64() {
            Some(value) => ToolResult::json(&json!({ "half": value / 2.0 })),
            None => ToolResult::error("`of` must be a number"),
        }
    }

    pulsar_plugins::inventory::submit! {
        McpToolRegistration {
            origin: pulsar_plugins::engine_origin!(),
            name: "half",
            title: "Half",
            description: "Half of a number.",
            input_schema: r#"{"type":"object","properties":{"of":{}}}"#,
            annotations: Annotations::READ_ONLY,
            call: half,
        }
    }

    #[test]
    fn a_tools_result_and_its_failure_reach_the_caller() {
        let running = McpServer::start(McpConfig::default()).expect("a server");
        let server = Server {
            url: format!("http://{}/mcp", running.local_addr()),
            token: running.token().to_owned(),
        };
        let answer = server.call("half", json!({ "of": 5 })).expect("an answer");
        assert_eq!(answer["half"], 2.5);
        let failed = server.call("half", json!({})).expect_err("a failure");
        assert!(failed.to_string().contains("must be a number"), "{failed}");
        assert!(server.call("no_such_tool", json!({})).is_err());
        let stranger = Server {
            token: "wrong".into(),
            ..server
        };
        assert!(stranger.call("half", json!({ "of": 5 })).is_err());
    }

    #[test]
    fn play_is_waited_for_until_it_runs_or_fails() {
        let state = |running: bool, building: bool, error: Value| {
            play_state(&json!({ "running": running, "building": building, "last_error": error }))
        };
        assert!(state(false, false, Value::Null).is_err());
        assert!(state(false, true, Value::Null).is_err());
        assert_eq!(state(true, false, Value::Null).unwrap(), None);
        assert_eq!(state(false, false, "no".into()).unwrap(), Some("no".into()));
    }

    #[test]
    fn a_program_that_closes_is_not_waited_for() {
        // This test's own program, given arguments it does not know, exits.
        let program = std::env::current_exe().expect("a program");
        let folder = std::env::temp_dir();
        let started = Instant::now();
        let error = Editor::start(&program, &folder, &folder, Duration::from_secs(60))
            .err()
            .expect("it is no editor");
        assert!(error.to_string().contains("closed"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(30));
    }
}
