# Agent chat tool permissions

The agent chat has no general filesystem or shell access: every capability is a
tool call, and file mutations end in an inline review (`.agents/CODE_EDITOR_AI.md`).
This document covers the layer that decides which of those calls run on their own
and which wait for the user.

## The model

- Two risk classes (`agent_chat_tools::policy::ToolRisk`): **ReadOnly** runs
  automatically; **Mutating** asks unless an allow rule covers it.
- Tools with no declared classification are treated as Mutating — unknown tools
  and future additions fail safe (ask).
- Approval rules are remembered **per tool name** in
  `.pulsar/agent_permissions.json` (`{ "allow": [...], "deny": [...] }`). A deny
  rule wins over everything; an explicit "always allow" supersedes a stale deny.
- Router tools (`call_plugin_tool`, `execute_plugin_tool`) are classified by the
  plugin tool they route to (`policy::effective_tool` reads `tool_name` from the
  arguments), so approving one review-gated edit does not blanket-approve every
  plugin capability. A router call with no resolvable target keeps its own name
  and therefore asks.

## Classification principles

Every entry in `curated_risk` (`crates/agent-providers/agent_chat_tools/src/policy.rs`)
follows one of these; the table is the single source, and a test
(`every_registered_builtin_is_classified`) fails when a newly registered builtin
has no declared risk.

1. **Reads, queries, bookkeeping, navigation** are ReadOnly — `cd`, `list_files`,
   `tree`, task list, subagent queries, editor/plugin discovery, `web_search`,
   `fetch_url`.
2. **Mutations with a built-in user decision point** are ReadOnly at the tool
   level: code editor proposals (`code_editor_propose_edit`, `_replace_file`) land
   in Mockaco's inline review, which *is* the approval. Asking twice would be
   friction without safety.
3. **Session-scoped scene edits that undo/redo covers** and that nothing persists
   until an explicit save are ReadOnly (level editor object/component/class/spline
   operations). The tools that persist (`level_editor_save_scene`, `blueprint_save`),
   delete (`level_editor_delete_objects`, `_remove_component`), or start disruptive
   modes (`level_editor_play_control`) ask. Graph editors get no such guarantee
   here, so blueprint/material-graph mutations ask while their queries do not.
4. **Everything else** — unknown names, unresolvable router targets — is Mutating.
   `cancel_subagent` asks too: it destroys in-flight work with no undo and no user
   decision point.

## Subagents cannot bypass the gate

A subagent runs on a worker thread with no UI, so it cannot show approval cards.
It is therefore offered **only read-only tools** (the same `risk_for` policy), plus
never the recursive/UI-only ones. This keeps `spawn_subagent` — itself ReadOnly —
from becoming a back door around the permission layer: anything gated stays with
the main agent, which can ask the user. Routing subagent execution through the gate
instead was rejected because there is no UI to answer it.

## The gate

`execute_tool_calls` (`crates/editor/ui_core/src/app/agent_chat_panel/stream_tools.rs`)
runs the policy before dispatch:

- ReadOnly or allowed → dispatched as before (parallel, on the short pool).
- Ask → a `StreamEvent::ToolApprovalRequest` goes to the UI and the worker blocks
  on an `ApprovalWaiter` (the same condvar pattern as open-file requests) until the
  card resolves. If the chat ends first, the wait denies: a tool nobody can approve
  must not run.
- Deny → the tool never runs; the model receives an error result ("denied by the
  project's permission rules") so it adapts instead of retrying.

The approval card (`DisplayItem::ToolApproval`, rendered in `render_items.rs`) shows
the tool name, a truncated argument preview and a risk chip, with **Approve /
Always allow / Deny**. Once decided it becomes a badge (approved / always allowed /
denied) so the transcript stays honest; a card restored from a finished chat shows
"no longer waiting" instead of dead buttons. The matching call inside its tool group
reads "waiting for approval…" rather than "running…". Stop and request-end paths
deny any pending approvals so no worker is stranded.

## Persistence

`.pulsar/agent_permissions.json` is declared in `engine_fs::disk_budget::locations`
as a setting rewritten in place (like `keybindings.json`). Without an open project
the rule cannot be persisted; that is logged and the tool simply asks again next
time — never silently allowed. A missing, corrupt or unreadable file means "no
rules" (every mutating tool asks), never guessed at.

## Plan mode

The composer carries a **Plan mode** toggle. While it is on, `request_prep` offers
the model only tools whose `risk_for` is ReadOnly and adds a system message telling
it to investigate and write out a plan rather than change anything. Because the
filter is the same predicate the gate uses, plan mode cannot drift from the policy:
a tool that asks in normal mode is also absent in plan mode. Subagents are unaffected
(they are read-only by construction already).

## Not built yet

- Plugin-declared risk on `DynamicTool` itself (would live in the toolbelt
  submodule); today the curated table plus router resolution covers every shipped
  tool, and unknowns ask.
- A permissions UI to browse/edit rules outside the approval cards.