# Portal Walk

A portal is a rectangular opening that shows what is on the other side of its partner, and a character that walks
into one comes out of the other. In this sample you walk into the portal in the first room, arrive in a second room
a hundred metres away and reach the green pad. It uses no Rust code, so **Play** runs it without building anything
first.

From the Pulsar-Native repository root:

```bash
just run-linked --project-path assets/examples/portal_walk
```

The two `PortalComponent`s are a pair because they share the Link ID 1. A portal is looked at from its local -Z, so
the first one is turned to face the player. Walk with WASD and look with the mouse.
