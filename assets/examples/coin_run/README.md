# Coin Run

A small complete game to play, read and start your own game from: collect five
coins in a walled arena, keep off the lava, and you have three lives. It uses no
Rust code, so **Play** runs it without building anything first.

## Run it

From the Pulsar-Native repository root, open it in the editor and press **Play**:

```bash
just run-linked --project-path assets/examples/coin_run
```

`just run-linked` builds the editor with every plugin linked into it, so it needs
[`just`](https://github.com/casey/just). A plain `cargo run` does not build the plugins.

Each round starts at a menu. Choose **Play**, then move with WASD, look with
the mouse, jump with Space and sprint with Shift. The menu also works with the
arrow keys and Enter, or with a gamepad.

Press Escape, P or a gamepad's Start button to pause. The pause menu saves to
and loads from three slots, and the title menu loads them too. Each slot shows when it
was saved, and saving over a save asks first. In the editor's
**Play** the saves are in `.pulsar/saves/` of the project.

**Options** changes the window, vsync, the frame rate cap, upscaling, bloom, the
look speed and whether looking up and down is inverted.
**Back** saves the choices. In the editor's **Play** the menu shows what you
pick, but the window and the quality stay as your project has them. Use
**Build & Run** to see them change.

To start your own game from it, copy this folder somewhere else and open the
copy.

## How it is put together

| File | What it does |
|---|---|
| `scene/default.level` | The arena, the coins, the lava and the object that holds the rules |
| `classes/Player.class` | The default player character with a `HealthComponent` and a `ScoreComponent` added |
| `src/classes/Rules/class.ts` | Counts coins and lives, wins or loses the match, restarts, drives the HUD |
| `src/classes/Menu/class.ts` | The title, pause, options and save menus, with the `graphics`, `game` and `save` nodes |
| `src/classes/Coin/class.ts` | Turns the coin, rings, gives a point to what touches it and goes away |
| `audio/coin.wav` | The sound of a coin, made for this sample |
| `src/classes/Hazard/class.ts` | Damages what steps into it |
| `ui/HUD.widget` | Coins, lives, health and the message in the middle |
| `ui/Menu.widget` | The buttons of the menus |

Each thing reports what happened to it and `Rules` decides what that means. The
coin does not know how many are needed, and the player does not know how many
lives there are.

## Things to try

- Add a sixth coin: duplicate one in the level and set `needed` in `Rules` to 6.
- Make the lava kill at once: set `damage` in `Hazard` to 100.
- Add a second hazard: duplicate `Lava` and move it.

`classes/Player.class` is a copy of the gameplay plugin's character, so a later
change to that character does not reach it.
