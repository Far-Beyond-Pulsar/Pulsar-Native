# Code editor AI integration

AI inside the script editor (`plugins/vendor/code_editor`, a host for the
Mockaco editor): an inline prompt, inline diff review of every AI edit, and
tools that let the agent chat panel read and edit the open buffers.

## Pieces

```text
agent chat panel (ui_core)                    code_editor plugin
  provider + model the user picked              script_editor/ai/
        │  sync_editor_llm()                      prompt.rs   what is asked / how a reply is read
        ▼                                         inline.rs   the prompt box (a Mockaco block)
plugin_editor_api::llm  ───────────────────────►  tools.rs    chat tools + UI-thread bridge
  EditorLlm: complete(request, on_chunk)        text_editor/buffer_tools.rs   answers tool requests

                                      Mockaco (mockaco-gpui / -diff / -renderer)
                                        blocks        reserved rows with a host view in them
                                        review        hunk-by-hunk accept / reject of a rewrite
                                        events        SelectionChanged, InlineAssistRequested (Ctrl+I),
                                                      QuickFixRequested (Ctrl+.), ReviewUpdated/Finished
```

### One language model, owned by the chat panel

Editors never configure providers. `AgentChatPanel::sync_editor_llm`
(`ui_core/.../agent_chat_panel/editor_llm.rs`) publishes the selected provider
and model through `plugin_editor_api::llm::set_editor_llm`, and withdraws it
while the provider is not `Ready`. It runs after anything that changes the
selection or a provider's state. Editors read it with `editor_llm()`; `None`
means "tell the user to set one up in Agent Chat".

The service is a process-wide static: right for the built-in editors (linked
once), invisible to a plugin loaded as its own DLL.

### Mockaco blocks (inline arbitrary UI)

`DisplayMap::set_blocks` reserves N display rows above or below a buffer line.
The rows are ordinary rows of the line's entry in the line index, so scrolling,
wrapping, folds, hit testing and the minimap needed no new coordinate system.
A block row has `DisplayRow::block = Some(..)`, an empty byte range at the
line's start (above) or end (below), and `continuation = true` (no line
number). Carets skip them (`skip_block_rows`), clicks on them are ignored by
the editor, and edits move blocks with their line (`remap_blocks` carries each
block's line start through the edit's change map).

`WgpuiEditorView::set_block(id, line, placement, rows, AnyView, cx)` pairs the
reservation with a GPUI view painted over it. Block ids below
`REVIEW_BLOCK_BASE` (`1 << 48`) belong to the host. A view in a block has its
own focus; the editor ignores key events unless it is the focused element.

### Inline review

`WgpuiEditorView::begin_review(proposed, cx)` applies the proposal to the
buffer in one transaction, makes the editor read-only, tints added lines, and
shows each hunk's replaced lines in a block above it with Accept / Reject.
The model is `mockaco_diff::review::Review` (line based, no GPUI): accepting
forgets a hunk, rejecting returns the edit that restores its original lines and
shifts later hunks. Keys: Ctrl+Enter accept all, Esc reject all,
Alt+Up/Down move between hunks. Hosts get `ReviewUpdated { pending }` and
`ReviewFinished { accepted, rejected }`.

Every AI edit goes through this -- from the inline box and from chat tools --
so the user always sees what changed and nothing is written until they decide.

### Inline box (Ctrl+I)

`InlineAssist` opens above the selection (or caret line) as a Mockaco block.
Kinds: Edit, Fix, Ask, Explain, Document, Tests. Edit-like kinds ask for a
single fenced block replacing the whole-line region, splice it into the file
and open a review; Ask/Explain stream prose into the box. The request carries
the region, trimmed surrounding code, and the diagnostics inside the region.
A reply is discarded if the file changed while it was written.

Entry points: Ctrl+I (Edit), Ctrl+. (Fix), the editor context menu.

### Chat tools

`code_editor_list_open_files`, `_read`, `_get_selection`, `_get_diagnostics`,
`_propose_edit`, `_replace_file`, `_go_to`. The chat runs tools on a worker
thread; open documents are GPUI entities. Each `TextEditor` registers a request
channel per open path (`ai::tools::register`) and answers on the UI thread
(`buffer_tools.rs`); the tool waits up to 20 s. Tools read the live buffer
(unsaved edits included). Edits are proposals: they open the inline review and
return `awaiting_user_review`. One pending review per file.

Files that are **not open** work too, without requiring the user to open them
first. `_read` falls back to disk (the result says `"source": "disk"`; with a
project open, reads stay inside it — containment mirrors the chat filesystem
tools). `_propose_edit`, `_replace_file` and `_go_to` ask the editor holding
the global open-handler slot — the most recently created `TextEditor`, which
registers itself in its constructor and releases only its own slot — to open
the path as an **unfocused** tab (`open_new_tab`) before proceeding, so every
edit still lands in the inline review and focus is never stolen. A bad proposal
is validated before anything opens. `_get_diagnostics` does not open anything:
a closed file has no language server attached, and the answer says so instead.
The chat agent never writes files directly — there is deliberately no general
filesystem or shell tool for it; every mutation is a plugin tool call that ends
in review. Beside these, the chat offers the engine's whole MCP tool catalogue
through `agent_chat_tools::mcp_bridge` (refreshed per request); those tools are
classified by their MCP annotations — see `.agents/AGENT_CHAT_PERMISSIONS.md`.
Completed units of file work land in AI-named local commits through the structured
git tools (`git_status`, `git_diff`, `git_log`, `git_commit`, `git_restore` —
`agent_chat_tools::git_tools`); rewinding is a revert-to-commit, not a snapshot.

### Chat context assembly

Two things ride along with every request so the AI does not need to be told what
it is looking at (both configurable under Editor Settings → AI → Context):

- **Project instructions** (`ai.project_instructions`, default `AGENTS.md`): the
  listed files, relative to the project root, are read while assembling the request
  and appended as a system block. Paths outside the project are refused (the check
  canonicalises, so `..` cannot walk out); missing files are skipped silently; each
  file is capped at 12 000 characters so instructions can never crowd out the dialog
  under compaction.
- **Active editor context** (`ai.active_editor_context`, default on): the file open
  in the active editor panel is named in a system message, so "this file" / "the
  selected code" has a referent without the user naming it.

`@file` references in a prompt expand to fenced contents with three upgrades over
a plain dump: `@file.rs:10-40` line ranges, directories become a bounded listing
(200 entries) instead of every file's text, and each file is capped at
`ai::FILE_REFERENCE_MAX_CHARS` (12 000) with a truncation notice pointing at
`code_editor_read`. Reads stay inside the workspace root; anything outside is
reported in the expansion rather than silently read.

## Not built yet

- Inline completions (ghost text) -- Mockaco renders none; `mockaco-lsp` can
  already issue `textDocument/inlineCompletion`.
- Code-action lightbulb / menu -- `mockaco-lsp` has code actions, the view has
  no surface for them; Ctrl+. currently opens the AI Fix prompt.
- Chat tools for hover / definition / references (the LSP calls are
  callback-based on the UI thread; they need a reply bridge like `buffer_tools`).
- Syntax highlighting of the replaced lines in a review hunk (plain text now).
- A floating "Ask / Edit" affordance on selection (`SelectionChanged` exists).
- Passing the selection to the chat panel automatically (the active file is passed).

## Changing Mockaco

Mockaco is its own repository, pinned by `rev` in `plugins/vendor/code_editor`,
`crates/editor/ui_git_manager` and `crates/editor/ui_session_sync`: the same
commit in all three, one that is on Mockaco's main. A local
`[patch."https://github.com/Far-Beyond-Pulsar/Mockaco"]` in the root
`Cargo.toml` is for trying edits only. Never commit it: the workspace then
loads on one machine.

## Chat panel: nothing blocks the UI thread

The agent chat panel (`ui_core::app::agent_chat_panel`) keeps all I/O and
provider work off the frame thread:

- Provider calls, `@file` expansion and tool execution run in the "Process AI
  chat request" editor task; events reach the UI through an unbounded channel
  that `spawn_stream_event_pump` drains in batches (chunks coalesced, 16 ms
  pacing, max 64 events per UI update).
- Chat saves serialize and write in the FIFO "Save AI chats" task.
- Chat loads do too: `bootstrap_chat_storage` (index scan of every
  `.pulsar/chats/*.json` plus the latest chat) and `load_chat_session` read
  and parse on the background executor ("Load AI chats" / "Open AI chat"
  tasks) and apply the parsed `ChatSessionFile` on the UI thread
  (`apply_loaded_chat`, no I/O). Before this the panel read and parsed every
  saved chat inside its constructor and on every history click.
- A bootstrap never replaces a chat the user already started or one in flight.
