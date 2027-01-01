# First Person

A small first person game: throw three switches to open the door, then walk out. Walk with WASD, look with the mouse and use a switch with E. It uses no Rust code, so **Play** runs it without building anything first.

From the Pulsar-Native repository root:

```bash
just run-linked --project-path assets/examples/first_person
```

`just run-linked` builds the editor with every plugin linked into it, so it needs
[`just`](https://github.com/casey/just). A plain `cargo run` does not build the plugins.

To start your own game from it, copy this folder somewhere else and open the copy. How it is put together is on the
[Sample games](https://pulsarnative.com/docs/guides/game-dev/sample-projects) page.
