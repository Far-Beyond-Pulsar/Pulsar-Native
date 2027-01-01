# 2D Platformer

A small 2D game: collect four gems and touch the flag. Walk with A and D and jump with Space. It uses no Rust code, so **Play** runs it without building anything first.

From the Pulsar-Native repository root:

```bash
just run-linked --project-path assets/examples/platformer_2d
```

`just run-linked` builds the editor with every plugin linked into it, so it needs
[`just`](https://github.com/casey/just). A plain `cargo run` does not build the plugins.

To start your own game from it, copy this folder somewhere else and open the copy. How it is put together is on the
[Sample games](https://pulsarnative.com/docs/guides/game-dev/sample-projects) page.
