# What Pulsar is for

The principles behind the engine. How it is built is in [`../ARCHITECTURE.md`](../ARCHITECTURE.md); what is being
worked on is on the [Pulsar Tracker board](https://github.com/orgs/Far-Beyond-Pulsar/projects/1).

## The aim

Pulsar aims to be a game engine people choose over Unity and Unreal. That is a long-term ambition, not a claim about
today. The way there is through what it does differently, not through copying every feature.

In the near term it is for:

- technical artists and small studios who want tools written in Rust;
- people who build editors for one field: an effect graph, a dialogue tree, a simulation;
- teaching and research on how real-time engines work.

## Principles

**Your game is a program of its own.** The engine generates a Rust project for your game and links only the plugins it
uses. The editor, the plugin loader, the AI chat and the importers are not in it. Play in Editor runs the same game
inside the editor, so what you test is what you ship.

**The editor and the game use the same data.** One component type is edited in the Inspector, ticked in the game and
drawn by the renderer. There is no second model to keep in step.

**Every kind of thing is a plugin.** Meshes, lights, physics, animation, input and Blueprints use the same plugin API a
third party gets. If the API isn't good enough for them, it isn't good enough.

**Plugins are native Rust.** They share the engine's types directly, with no scripting sandbox or binding layer between.
In exchange, a plugin library is never unloaded, and it must be built with the engine's compiler.

**Types describe themselves.** Editors, scripts, the save format and shared editing work from reflection. A new
component appears in all of them without an editor written for it.

**Game logic in the language you like.** Blueprints and TypeScript compile to one script format; Rust compiles into the
game. They see the same components, events and functions.

**Files may be anywhere.** Project files go through one virtual filesystem, so the same editor opens a local project, a
remote one, or a friend's.

**The AI assistant is a user of the engine.** Plugins offer it tools, and it goes through the same edits, undo and
permissions as a person.

**Cost follows what changed or what is seen.** A large scene that stands still should cost almost nothing.
