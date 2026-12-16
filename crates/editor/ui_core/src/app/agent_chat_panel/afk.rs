use agent_chat_core::{ToolCall, ToolDefinition};
use serde_json::json;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum ChatMode {
    #[default]
    Agent,
    Plan,
    Afk,
}

impl ChatMode {
    pub(super) const ALL: [Self; 3] = [Self::Agent, Self::Plan, Self::Afk];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Agent => "Agent",
            Self::Plan => "Plan",
            Self::Afk => "AFK",
        }
    }

    pub(super) fn description(self) -> &'static str {
        match self {
            Self::Agent => "Use tools and make changes",
            Self::Plan => "Investigate and propose a plan",
            Self::Afk => "Keep going until the completion tool runs",
        }
    }
}

pub(super) const COMPLETE_TASK: &str = "complete_task";

pub(super) const INSTRUCTIONS: &str = "## AFK mode\nContinue working on the user's task until all requested work is complete and you have verified the result. A text reply alone will not end the run. When genuinely finished, call complete_task by itself and summarize the result and how you verified it. If work remains, keep working. Never claim completion to escape a blocker.";

pub(super) const REPROMPT: &str = "The preceding turn ended without calling complete_task. Continue the original task. Check what remains, do and verify the remaining work, then call complete_task by itself when the task is genuinely finished.";

pub(super) fn completion_tool() -> ToolDefinition {
    ToolDefinition {
        name: COMPLETE_TASK.into(),
        description: Some("End this AFK run after completing and verifying the user's task. Call this tool on its own, after all other tool calls have finished.".into()),
        parameters_json_schema: json!({
            "type": "object",
            "properties": {
                "summary": {"type": "string", "description": "What was completed and how it was verified."},
                "verified": {"type": "boolean", "enum": [true], "description": "Confirm that all requested work is complete and you checked the result."}
            },
            "required": ["summary", "verified"],
            "additionalProperties": false
        }),
    }
}

/// Only a valid completion call in its own round can end AFK. In a mixed round
/// other tools must complete before the model can verify their results.
pub(super) fn completion_summary(call: &ToolCall, call_count: usize) -> Result<&str, &'static str> {
    if call_count != 1 {
        return Err("Call complete_task by itself after the other tools finish.");
    }
    let Some(args) = call.arguments_json.as_object() else {
        return Err("Provide a completion summary.");
    };
    if args.len() != 2 || args.get("verified").and_then(|value| value.as_bool()) != Some(true) {
        return Err("Confirm that the work is verified before calling complete_task.");
    }
    args.get("summary")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|summary| !summary.is_empty() && summary.len() <= 4096)
        .ok_or("Provide a nonempty completion summary (up to 4096 bytes).")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_requires_a_summary_and_its_own_round() {
        let mut call = ToolCall {
            id: "1".into(),
            name: COMPLETE_TASK.into(),
            arguments_json: json!({"summary": "Completed and verified.", "verified": true}),
        };
        assert_eq!(completion_summary(&call, 1), Ok("Completed and verified."));
        assert!(completion_summary(&call, 2).is_err());
        call.arguments_json = json!({"summary": "Incomplete.", "verified": false});
        assert!(completion_summary(&call, 1).is_err());
        call.arguments_json = json!({"summary": " ", "verified": true});
        assert!(completion_summary(&call, 1).is_err());
    }
}
