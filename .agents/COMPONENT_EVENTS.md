# Component events

How a component raises events that scripts and Rust can hear, and how the Blueprint editor knows which events a component has.
There are three sources:

| The events come from | Declared with | Example |
|---|---|---|
| the component's code | `#[component_events]` | the terrain's `block_broken` |
| an asset one of its properties names | `AssetEventSource`, once per asset kind | an animation's notifies, an input mapping's actions |
| its own values | `#[bp_event_source]` | a mode that changes the payload |

The editor and the compiler ask one function, `component_events` (`engine_backend/src/scene/asset_event_sources.rs`), and name
no plugin, class or property.

## Events in code

```rust
#[component_events(class = "VoxelTerrainComponent")]
pub trait TerrainEvents {
    #[bp_event]
    fn block_broken() -> BlockData {}
}
```

- The macro makes the event `VoxelTerrainComponent.block_broken`, its Blueprint pins, and a method that raises it:
  `context.events.block_broken(data)`. Arguments become pins with their names. The returned type becomes the `payload` pin.
- Arguments and payload are named, concrete types. A payload is a registered value type (`#[engine_class]`).
- Rust hears it with `#[bp_handler("block_broken")] fn on_block_broken(&mut self, ctx, data: BlockData)` in the component's
  `#[register_component_runtime]` block.
- An event is raised on the instance's own entity. It is queued, and delivered between phases:
  [COMPONENT_LIFECYCLE.md](COMPONENT_LIFECYCLE.md), "One frame of the game".
- Fields cross a plugin's DLL boundary as bytes in a versioned envelope (`PSEV`). There is no tool that migrates a payload whose
  fields changed.

## Events of an asset

A property of type `AssetRef<K>` already says what it points at, so the plugin that owns the asset kind says which events it
raises:

```rust
AssetEventSource::for_kind::<AnimationGraphAssetKind>(pulsar_plugins::origin!(), declare)
// fn declare(cx: &mut SourceCx<'_>, asset: &str) -> ComponentEventCatalog
```

`SourceCx` reads files and records what the answer depended on. The answer is cached and dropped when one of those files
changes, so asking again reads nothing. The source also names the assets behind the events (`depend_on_asset`): they become
dependencies of a Blueprint that uses them, and a renamed action makes the compiled class stale.

- A property that names its asset by a plain path is registered as an `AssetPathSlot`. New components should use `AssetRef<K>`.
- `#[property(events = false)]` leaves an asset property out.
- An event name that contains `::` belongs to an asset. The compiler knows no more than that.

**Families.** An asset with many similar events offers one node with parameters instead of a list. `On Input Action` is one
node with an action and the phases to hear. Each phase is an execution output, and the value pin has the action's type. A
family (`EventFamily`) stores choices by asset id, so a renamed action still works, and a compile resolves only the nodes the
graph uses. The old one-entry-per-phase input events are still offered as well, because a class without a player input
component has no mapping to choose from.

**Calls.** The same source can offer calls: `SourceCx::offer_call(CatalogCall { .. })` binds a method of the component to one
thing in the asset. The widget source offers a set and a get for each parameter of a widget. A saved call that the asset no
longer offers is a compile error that names the asset.

## Events of a component's values

One `#[bp_event_source] fn events(&self) -> Vec<DynamicEvent>` in the `#[world_component]` block. It must depend only on `self`:
the editor calls it on saved data. The component raises these events itself, by name.

## Budgets

`plugins/installed/tests/plugin_contracts/event_budgets.txt` holds what this may cost, and `event_budgets.rs` checks it. The
number may only go down. Measured on an unoptimized build on four cloud cores: about 4 µs when cached for one component, 195 µs
for 50, and about 30 ms for a first read.

## Not done

- The first read of an input mapping scans every input file of the project, so 50 components with different mappings pay for it
  50 times.
- When an action is deleted, its node keeps its pins and wires and its parameter panel says why, but the Problems list and the
  compile error don't name the action.
- Saving an action doesn't recompile the classes that use it. The next compile or Play does.
- TypeScript doesn't check an event's name or payload when it compiles, and no typings list a widget's buttons.
- A script can't drive a widget on another object.
