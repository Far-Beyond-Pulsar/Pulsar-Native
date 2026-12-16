# Agent chat prompt commands

A leading `/name` in the composer expands to a project prompt template, so a team
can ship reusable prompts with the repository instead of pasting them every time.

## Where they live

`.pulsar/commands/<name>.md`, relative to the project root — one Markdown file per
command, named without the extension. The folder is optional; with no folder there
are simply no commands.

```text
.pulsar/commands/
  review-level.md      /review-level  →  "Review this level for …"
  fix-diagnostics.md   /fix-diagnostics
```

## How expansion works

`expand_slash_command` (`crates/editor/ui_core/src/app/agent_chat_panel/commands.rs`)
runs when the user presses Send:

- Only a **leading** `/word` is a command. `say /fix later` is ordinary text; so are
  a bare `/` and `//x`.
- Whatever followed the name becomes `$ARGUMENTS`; every occurrence in the template
  is replaced with it. A template without the placeholder ignores them.
- The file is read through a canonicalised containment check, so a command cannot be
  resolved outside the project (`..` in a name does not walk out).
- A known-looking command whose file is missing expands to an error note rather than
  silently sending `/name` to the model — the user asked for something specific and
  deserves to hear that it does not exist. With no project open there is nothing to
  resolve against, so the text goes through unchanged.

The expanded text is what gets sent; the transcript shows the expansion, so the user
sees exactly which template ran.

## Not built yet

- Autocomplete / a picker for command names as the user types `/`.
- Per-chat or per-project overrides of a shipped command.