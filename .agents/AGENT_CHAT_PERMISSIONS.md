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
- Running without approval is not the same as changing nothing. Plan mode and
  subagents use `policy::is_read_only`, a separate positive mark (below).
- Tools on `policy::always_asks` (`git_commit`) ask on every call, in every mode.
  An allow rule for them, old or hand-written, is ignored; a deny rule still wins.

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
4. **Writing to the repository asks**: `git_commit` every time, `git_restore`
   unless an allow rule covers it.
5. **Everything else** — unknown names, unresolvable router targets — is Mutating.
   `cancel_subagent` asks too: it destroys in-flight work with no undo and no user
   decision point.

## Git tools

The agent's checkpoint backbone is five structured `git2` operations
(`agent_chat_tools::git_tools`) over the workspace repository — never a shell,
never an arbitrary command:

| Tool | Class | What it does |
|---|---|---|
| `git_status` | ReadOnly | branch, ahead/behind when an upstream is known, short-status of the worktree. |
| `git_diff` | ReadOnly | unified diff vs HEAD or between two refs, optional path filter, capped at 128 KB with a notice. |
| `git_log` | ReadOnly | recent commits (hash, author, date, subject), bounded limit. |
| `git_commit` | Mutating, **always asks** | stages and commits with the agent's own message; `paths` scopes it to named files/directories, omitting them commits all current changes. |
| `git_restore` | Mutating | restores paths (or the whole tree) to a commit/ref — overwrites worktree content and deletes files added since, so it asks. |

`git_commit` asks every time: without `paths` it takes the user's half-finished
work into the commit. Its card has no **Always allow**, and in place of the
argument preview it lists the message and the files the commit would record
(`git_tools::commit_preview`, which builds the tree with the same code as the
commit, without writing the repository's index). The list is taken when the card
is made; a file changed while the card waits is committed as it is by then.

The request carries a few lines of git-checkpoint guidance (`request_prep.rs`) so
the agent knows to commit finished units with descriptive names and to rewind its
own edits through `git_restore`. A workspace that is not inside a git repository
gets an actionable error from every tool, never a panic.

## The engine catalog bridge

The chat also offers the engine's own MCP tool catalogue (`pulsar_mcp::catalog`
— every `McpToolRegistration` from the engine and the enabled plugins, plus the
host's runtime providers) through `agent_chat_tools::mcp_bridge`: each entry is
wrapped as a `ChatTool` whose definition comes from its `ToolInfo` and whose
execution calls `catalog::call`. The catalogue changes while the editor runs
(plugins load and unload), so the bridge refreshes **once per request** on the
chat worker (`refresh_catalog_tools`, called from the agent-chat worker in
`ui_core` before definitions are assembled): tools that appeared after the panel
was built become offered and callable without an editor restart, entries the
catalogue no longer lists are dropped, and a name already taken by a chat tool
wins — the catalogue entry is skipped (logged once, never an error).

Catalogue-backed tools are deliberately **absent from `curated_risk`**: their
classification comes from their MCP annotations at decision time —
`read_only == true` → ReadOnly, everything else Mutating (asks), via
`risk_for`'s catalogue lookup (`mcp_bridge::catalog_risk`, reading the snapshot
the last refresh took). A name in neither source still asks. The gate test's
exemption for them is deliberate: nothing dynamic runs without a declared risk.

## Subagents cannot bypass the gate

A subagent runs on a worker thread with no UI, so it cannot show approval cards.
It is therefore offered **only tools marked read-only** (`is_read_only`, as in
Plan mode), never the recursive/UI-only ones, and a call to anything it was not
offered is refused without running. Routing subagent execution through the gate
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

The composer's mode menu has **Plan**. In it `request_prep` offers the model only
tools for which `policy::is_read_only` is true, adds a system message telling it
to investigate and write out a plan, and `execute_tool_calls` refuses a call to
any other tool.

The mark is positive, so whatever nobody marked is withheld: a curated tool must
be on `CHANGES_NOTHING` (level editor edits, undo/redo, camera and view changes
and code editor proposals are not, though they run unasked in Agent mode), and a
catalogue tool must be the engine's own and annotated `read_only`. Plugin tools
and the plugin routers are never offered.

## Not built yet

- Plugin-declared risk on `DynamicTool` itself (would live in the toolbelt
  submodule); today the curated table, router resolution and the catalogue's
  annotations cover every shipped tool, and unknowns ask.
- A permissions UI to browse/edit rules outside the approval cards.