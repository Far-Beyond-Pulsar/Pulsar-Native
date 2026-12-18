Status: proposed (2026-12-16). Not built. Revises `MULTIUSER_EDITING_SPEC.md`; where the two differ, this plan wins. Everything the spec says about the code was taken from the spec, not re-checked; the "Unverified" section lists what must be spiked first.

# Multiuser editing: the plan

## 1. Goals and the bloat budget

1. A field is shared by declaring it on the **state**, in one attribute. Widgets inherit it.
2. Per-field control: whether it replicates, how it merges, how fast, who may write it.
3. No cost when not collaborating. The `collab` cargo feature compiles the runtime out; with it off the only residue is const metadata.
4. Core and editor learn no kind, plugin or tool (layer gate holds). Plugins and user apps join through a derive and one trait, never by editing core.
5. Per-control network code is zero. Gizmos, scripts, importers and plugins are covered by capture, not by call sites.

Bloat budget, enforced in CI: a `collab`-off build adds no dependency, no runtime allocation and no measurable frame time versus today.

## 2. What stays from the spec

Authority validates every edit (Studio service, or the P2P host for a term). One workspace session holds many document sessions, routed by `DocumentId`. Typed versioned envelope and four lanes (control, scene transactions, text ops, lossy presence). Bounded decode, preflight-then-atomic-commit apply, remote origin that suppresses echo. Compensating undo, not shared snapshot stacks. No raw SceneDB `Delta` on the wire. Selection, camera, layout stay local; selection travels as presence. v1 excludes offline merge, runtime gameplay sync and host migration (host loss freezes writes, then rejoin from checkpoint). Security and limits in spec section 9 stand unchanged.

## 3. What changes from the spec

| # | Spec said | Plan |
|---|---|---|
| 1 | `.replicates(true)` on a widget is the product contract | `#[property(replicate(..))]` on the state is the API; widget methods only override and can only tighten |
| 2 | Author commits only after the authority broadcasts back, with a preview in between | **Decided (D1)**: optimistic local apply; the authority acks or rejects, a reject rolls back (one path, section 6a) |
| 3 | Capture "stable IDs and field values" from the component journal | Journal names changed components; a reflection diff against a per-document shadow runs only for those components that have a replicated field (spike S1) |
| 4 | Persisted stable `FieldSchemaId` | Wire identity is `Class.field` plus a per-class schema fingerprint; handshake interns shared fields to session-local small ints. No persisted numeric ids |
| 5 | Scene, text and graph adapters implied | One `DocumentAdapter` trait is the only extension point (section 5) |
| 6 | Phase 0 gates everything (UUID migration, registry, transitions) | `DocumentId` on the wire from day one, derived from the canonical path; UUID migration deferred; "failed load keeps the old scene" and explicit document transitions land as independent PRs |
| 7 | Text: "CRDT/OT" | Adopt a CRDT library behind the adapter (decision D2); no home-grown merge |
| 8 | 18-38k LOC estimate | Dropped; re-estimate per phase after S1 and S2 |
| 9 | No cost ceiling | Per-document, per-frame time budget for capture, diff and apply; overruns coalesce and never block the frame |

## 4. The API

### State (most developers stop here)

```rust
#[derive(EngineClass)]
struct PointLight {
    #[property(replicate)]                       // shared, last accepted write wins
    color: Color,

    #[property(replicate(rate = OnCommit))]      // drag preview is lossy and not durable
    position: Vec3,

    #[property(replicate(lock = Lease))]         // one editor at a time
    shadow_atlas_slot: u32,

    #[property(replicate(host_only))]            // everyone sees it, only the host writes it
    quality_tier: Tier,

    #[property(replicate(presence))]             // never stored, shown as who-is-here
    debug_pin: bool,

    #[property]                                  // no attribute: local. This is the default.
    gpu_row: RowIndex,
}
```

### Hand-built bound controls

```rust
TextInput::new(&field).replicates(true);              // inherits the schema policy
number_input(&field).replication(Policy::lease());    // tighten only
slider(&field).replicates(false);                     // this view opts out
```

An unbound element that asks to replicate panics in dev and shows a visible error in release: it has no stable field identity.

### App state on the UI framework

```rust
#[derive(Replicated)]
struct Settings { #[replicate] theme: Theme, #[replicate(merge = Text)] notes: String }

let doc = app.collab().open::<Settings>(doc_id);     // bindings come from the derive
```

### Policy axes

| Axis | Values |
|---|---|
| Mode | `Local` (default), `Shared`, `Lease`, `HostOnly`, `PresenceOnly` |
| Merge | `LastWrite` (default), `Text` (CRDT), `SetUnion`, `Custom(fn)` |
| Rate | `Realtime`, `Coalesce(ms)`, `OnCommit` |
| Min role | `Viewer`, `Editor`, `Admin` |
| Undo | joins the author's undo group, or `NoUndo` |

Policy is const data in `RuntimeTypeInfo`. The authority enforces it on every operation. A client can never loosen it. Unknown plugin fields default to local and are marked unsupported in the inspector.

## 5. The one extension point

```rust
pub trait DocumentAdapter: Send + 'static {
    type Op: Encode + Decode;                       // bounded, fingerprinted
    fn capture(&mut self, out: &mut Vec<Self::Op>); // local changes since last call, coalesced
    fn validate(&self, op: &Self::Op, who: &Participant) -> Result<(), Reject>;
    fn apply(&mut self, ops: &[Self::Op], origin: Remote) -> Result<(), Reject>; // atomic
    fn snapshot(&self) -> Snapshot;
    fn restore(&mut self, s: Snapshot) -> Result<(), Reject>; // validates fully before replacing
    fn presence(&self) -> Presence;                 // lossy lane, namespaced by DocumentId
}
```

Implementations, in order: the level scene (SceneDB `World` plus stable-ID resolver), a text buffer (CRDT library), derive-generated app-state documents, then graph and table editors through `plugin_editor_api`. The protocol knows documents and opaque bounded ops; it knows no kind.

## 6. Architecture

```
widget / gizmo / script / tool ──write──> World (normal path, unchanged)
                                            │ change journal (own cursor, non-destructive)
                              [collab] capture: changed components with replicated fields
                                            │ reflection diff vs per-document shadow
                                            ▼
                               DocumentAdapter::capture -> Op (field-level, stable ids)
                                            │ per-document session, operation id
                                            ▼
                       CollaborationTransport (P2P host | Studio service | relay fallback)
                                            │ authority validates, sequences
                                            ▼
        every replica: validate -> preflight -> atomic apply (origin = Remote) -> ack
```

### 6a. Optimistic apply rules (D1)

Each replica keeps a **confirmed** state (what the authority has accepted, in sequence order) and a queue of **pending** local ops (sent, not yet acked). What the user sees is confirmed with the pending ops replayed on top.

- Local edit: apply to the displayed state, queue it, send it. Local undo entry is created at once, marked pending.
- Remote accepted op on a field with a pending local op: update confirmed, replay pending on top. The local value stays on screen. The final value is decided by the authority's order: if the local op is sequenced after, it wins (last accepted write); if before, the ack arrives after the remote op and the display converges to the accepted state with no extra message.
- Reject (policy, lease held by someone else, stale reference, deleted target): drop that op and every pending op that depends on it, show the typed reason on the field, fall back to confirmed. The undo entry is removed.
- Structural ops (create, delete, reparent) that depend on a rejected op are rejected with it. Create uses an authority-issued id, so a pending local create shows under a provisional id that is rewritten on ack.
- Leases: an op on a `Lease` field is never optimistic until the lease is granted; the control shows the lease as acquiring and applies on grant.
- Drag streams: preview frames are optimistic and coalesced; one canonical commit op on release, one undo entry.
- Reconnect: resend pending ops with the same operation ids; the authority de-duplicates. If the document needs a snapshot, pending ops are replayed on it and any that now fail are rejected as above.
- Pending depth and age are bounded; past the bound the field shows a "not synced" state and further edits to it queue locally.

Cost accepted: a rollback path, a replay step on every remote op for fields with pending local edits, and provisional-id rewriting for creates. Tests: ordering races (local before and after remote), reject cascades, reconnect with pending ops, provisional ids.

New crate `engine_collaboration` (leaf, behind `collab`): session, document registry, capture, apply, snapshots. Nothing in core depends on it.

## 7. Phases and gates

Each phase is a vertical slice, behind `collab`, with its gate.

- **P0 Identity and lifecycle.** `WorkspaceId`, `DocumentId` (canonical project-relative path plus kind), document registry; Open/New/Save As/close as explicit detach/attach; candidate-state load. Gate: two levels open give two independent document sessions; failed load keeps the old binding; path aliases cannot make two writable replicas.
- **P1 Schema and derive.** `replicate(..)` attribute, const policy in `RuntimeTypeInfo`, fingerprint and handshake interning, `#[derive(Replicated)]`. Gate: derive output deterministic; collab-off build identical in size and deps (CI check).
- **P2 Scene capture and apply.** Journal cursor, shadow diff, origin tag, atomic apply with SceneDB parity (GPU mirror, subscriptions, lifecycle). SceneDB changes merge dependency-first, then re-pin. Gate: remote apply emits zero outbound ops; malformed batch has zero partial effect; random entity allocation yields identical stable-target results; journal overflow resnapshots only that document.
- **P3 Protocol and P2P.** Envelope, per-document sequence, acks, reconnect, snapshot chunking, limits; P2P host as authority behind `CollaborationTransport`. Gate: oversized, malformed, duplicate, stale, reordered and cross-document packets rejected before any state change; relay fallback yields identical ordered state.
- **P4 UI binding and presence.** `ReplicationBinding` replaces the JSON `ReplicationRegistry` (delete the old module); remote focus and caret decoration; origin-aware observers. Gate: `TextInput::new(&field).replicates(true)` emits one intent and presence; a remote change updates the control once, no echo; unbound or elevated-policy use is rejected.
- **P5 Text and specialised adapters.** CRDT text buffer behind WGPUI inputs and the code editor; graph and table adapters. Gate: concurrent insert/delete converges under delay, reorder and reconnect; remote carets stay attached; undo only compensates the author's own ops.
- **P6 Studio adapter and recovery.** Same protocol over the Studio session; checkpoints, replay, schema migration, collaborative undo, diagnostics. Gate: one conformance suite passes on both transports.

## 8. Who is affected

| Area | Change | Size |
|---|---|---|
| `pulsar_reflection`, `engine_class_derive` | Policy metadata, `replicate` and `Replicated` | Small (const data) |
| `pulsar-multiplayer-core` | Typed envelope and lanes replace loose messages | Medium |
| `engine_collaboration` (new, optional) | Session, registry, capture, apply, snapshots | Largest |
| SceneDB (separate repo) | Origin tag, validated apply; dependency-first merge and re-pin | Small, cross-repo |
| WGPUI | `ReplicationBinding` and builder methods behind a feature; old 1,791-line module deleted | Net negative |
| `ui_level_editor`, `ui_multiplayer`, `ui_multiuser_status` | Document binding and transitions; session bridge moves to typed messages; per-document presence | Medium |
| Plugins | Nothing unless they opt in; unannotated fields stay local | About zero |

Developers:
- **Component and plugin authors** add `replicate(..)` to the fields they want shared. No attribute means local, so existing code cannot leak state.
- **App developers on WGPUI** get the derive, `open`, and widget overrides. Collab-off apps pay nothing.
- **Framework maintainers** own one pipeline. A new field type needs a codec only if it is not a reflected primitive. Changing a field's fingerprint or codec is a schema-version bump. One conformance suite runs on every transport. Every rejected op carries an operation id and a typed reason.

## 9. Decisions

- **D1 Optimistic apply (decided 2026-12-16).** A local edit applies to the replica at once and is sent with an operation id; the authority acks or rejects. Replaces the spec's apply-after-broadcast with a preview. Rules in section 6a.
- **D2 Text CRDT (decided 2026-12-16).** Adopt a library behind the text `DocumentAdapter`; no home-grown merge. Which library is not chosen yet: spike S2 below picks it. The cost accepted is a dependency and its wire format, so the library's ops travel inside our envelope (our versioning, limits and authorization wrap them) and no other crate names the library's types.
- **D3 Scalars through the authority (recommended, stated).** One round trip hidden by local apply or preview; per-field CRDT with hybrid logical clocks was rejected because permissions and structural ops still need an authority, which would leave two models running.

## 10. Unverified, and spikes to run first

- **S1 Field-level capture.** `ECS.md` says a write guard records a component-level change on drop. The shadow-diff design assumes the diff cost is proportional to changed components. Measure it on a large level before building P2.
- **S2 Pick the text CRDT library (before P5).** Candidates to compare include Loro, yrs, Automerge, diamond-types and cola (current state of each not checked for this plan). Criteria, all measured on a large source file and a long edit history:
  - Authority fit: ops can be validated and sequenced by our authority, and a rejected op can be dropped. A library that only merges peer to peer must still work behind an ordering authority.
  - Remote carets and selections that map through edits (stable cursor positions).
  - Per-user undo that compensates only the author's own ops.
  - Bounded decode: a hostile update cannot allocate without limit (spec section 9); history compaction and snapshots exist.
  - Memory and time on a large file; size of the dependency tree under the `collab` feature; licence compatible with the repository.
  - Wire format versioning, so a library upgrade does not break sessions.
  Output: a short comparison in this file and the chosen crate pinned to a version.
- The spec's claims about `SharedChangeTracker` (single destructive drain), `Delta::apply` safety and the WGPUI replication internals were not re-read against source for this plan.
- The `replicate(..)` attribute grammar was not checked against the `#[property]` parser in `engine_class_derive`.
- Performance numbers: none exist. P2 and P3 gates must produce them.

## 11. SceneDB replication: one vocabulary (added 2026-12-16)

SceneDB already ships a replication layer (`scenedb_api/src/replication.rs`, README "Replication primitives"): per-field `#[derive(Replicate)]` with `#[replicate(encoding, condition)]`, a schema registry with a handshake, `Delta` capture through `ChangeTracker`, `Snapshot` capture and restore at exact `Entity` bits, an `AuthorityTable` with per-field owners, a frame-based prediction `Reconciler`, event/RPC channels, and `RelevanceSet` interest filtering. The engine uses none of it yet (no `Replicate` derive, no `ReplicationRegistry` outside SceneDB), so nothing needs migrating. Games and the shared 3D scene must use the same declaration, so this plan does not add a second one.

Rules:

1. **One declaration per field.** For scene components the declaration is SceneDB's `#[replicate(...)]`. The editor-collaboration axes (merge, lease, rate, min role, undo) are added there as optional extra keys with defaults, so a game's existing `#[replicate(encoding = .., condition = ..)]` keeps its meaning. The `#[property(replicate(..))]` spelling in section 4 is sugar the `EngineClass` derive forwards to the same schema; it never creates a second registry.
2. **Mapping.** `Always` and `InitialOnly` map to `Shared` and create-time-only. `ServerToClient` and `HostOnly` are the same rule. `ClientToServer` maps to a client-writable field. `Ownership::{Server, Client, Shared}` becomes who may write, and `Lease` is a time-limited `Ownership::Client`. `Multicast` events map to the event lane.
3. **The generic core owns no SceneDB type.** The `collab` crate in the UI repo (ids, schema, optimistic engine, protocol, transport, text) has no SceneDB or GPUI dependency; it is what the example app and the tests exercise. The scene `DocumentAdapter` lives in the engine (`engine_collaboration`) and is the only place both vocabularies meet.
4. **Games and shared scenes use the same pipeline.** Capture, `Snapshot` join, ordering, ack and rollback are shared. A game adds `RelevanceSet` interest and the frame `Reconciler`; the editor adds leases, roles, undo and presence. The optimistic rules in section 6a are the editor form of the `Reconciler`; the scene adapter must reuse `Reconciler` for transform-like fields in game mode instead of a second replay path.
5. **SceneDB changes the plan needs** (dependency-first, then re-pin): an ordering guard and sequence in `Delta::apply`; validated, atomic, origin-tagged apply; field-level change capture (S1); bounded decode with sender context. The README already flags the missing ordering guard.
6. **Entity bits.** A peer that joins by `Snapshot::restore_to_world` gets the authority's exact `Entity` bits, so within a session replicas agree on them. The spec's stable-ID mapping is still required for peers that load the level file independently, and for editor-local entities that must never collide with replicated ones. Which of the two the level editor uses is decision D4 (open, confirm before the engine phase).

## 12. Build layout and order

Generic work first, in the UI repo (`crates/ui/wgpui-component`, own workspace):

| Piece | Where | Needs GPUI |
|---|---|---|
| `collab` core (ids, schema, values, ops, optimistic engine, authority, protocol, limits, transports, presence, text, snapshots) | `crates/collab` | no |
| `Replicated` derive | `crates/collab-derive` | no |
| `ReplicationBinding`, builder methods, remote decorations | `crates/ui/src/collab/` behind feature `collab` | yes |
| Example app | `examples/collab_demo.rs` | yes |
| Deterministic simulator and conformance suite | `crates/collab/tests`, `collab::testkit` | no |

Then the engine: `engine_collaboration` (scene adapter over SceneDB), SceneDB additions, level editor binding, deletion of `ui::replication` and the `ui_multiplayer` bridge move. The UI repo has uncommitted edits (button, number_input, text_input) that are not part of this work; the binding edits sit on top of them and nothing is committed or pushed by the agent.

## 13. Issues log

Non-blocking issues found while building go here, with their state; they are fixed in a cleanup pass after all phases are built.

| # | Issue | State |
|---|---|---|
| 1 | **S2 result (2026-12-16): Loro chosen for text.** Measured in a scratch crate on 20,000 random and mutated update buffers fed to import: Loro 0 panics, 79 ms total; yrs 141 panics and about 335 s total (individual mutated inputs ran for seconds), so yrs cannot sit behind an authority that imports untrusted updates. Both converged on a concurrent insert/delete test; Loro's stable cursor followed an insert (position 3 became 5). Loro's update for the same small document was 198 bytes against yrs's 37, so per-edit overhead is higher. Not measured: allocation bounds on crafted input, large-file memory and time, undo-manager behaviour, dependency-tree size. Mitigation until those are measured: the authority bounds every update by `Limits::max_frame`, imports under `catch_unwind`, and the text adapter gets a time and size budget per import. diamond-types, cola and Automerge were not run. | decided; measurements above still to do in P5 |
| 2 | Source bugs found by the test agents and fixed (2026-12-16): fixed-size array fields accepted any list length (`FieldDesc.fixed_len`, in the fingerprint); snapshot size guard assumed 22 bytes per object, real minimum 18; derived `Replicated::set` did not check the schema; `metrics().accepted` counted a duplicate submit (now `SubmitResult`); a create could seed a presence-only or local field with a non-default value (now `NotReplicated`); resuming a session reset a role the host had changed (a demotion was undone by reconnecting); a resume ignored `max_participants`; a refused join still made the peer a member; `Leave` by a non-member announced a "left" marker; a Hello name over 64 bytes could not be decoded (decode limit 256, host truncates to 64 chars). | fixed, covered by tests |
| 3 | `StateDoc::apply` does not enforce a field's mode on `Set` and has no ownership or role rule on `Delete`: the authority (`authorize`) and the replica preflight enforce mode and role, and `Delete` needs only the object-level Editor role. A delete-owner-only policy is not offered. | by design; revisit if per-object ownership is wanted |
| 4 | Create may set the initial value of a `Lease` field freely (nobody can hold a lease on an object that does not exist yet). | by design |
| 5 | Replica defects found by the replica/convergence tests and fixed (2026-12-16): a resync request was queued but never sent (state `Joining` drained nothing); ops left out of op-number order while an earlier `OnCommit`/`Coalesce` op was held, so the authority answered the delayed op `Stale` and the replica wedged (fix: the **wire number** is assigned when an op is first sent, `Pending.wire`, so numbers rise in send order; a confirmation of a non-front op re-orders the view); a dead op whose `Rejected` was lost in a cut was never resent (now every op with a wire number is resent after a reconnect so the authority repeats its verdict); custom-merge and set-union fields were coalesced as overwrites (now only `Merge::LastWrite`); an offline edit was merged into an op the authority may already have applied (now only never-sent ops merge); a write coalesced across a batch touching the same field (now the lookup sees every op touching the field); `Client::add_doc` joined with term 0 and never saw an authority restart (the client keeps the session term); `local_applied` did not revert on `NotReady`. Verified by 107 replica tests, 11 convergence tests and 7.4 s of seeded soak (cuts, reordering, duplicates, corruption, short logs, tight pending, fast leases). | fixed |
| 6 | Trade-off in fix 5: an unreleased `OnCommit` op does not block later ops from being sent (they take later wire numbers and the view is re-ordered on confirmation). The authority therefore applies a later edit before a drag's commit; the result is the same as the author saw because ops on one field overwrite. | decided, no action |
| 7 | Not done yet: `Cargo.lock` of the standalone UI workspace (`crates/ui/wgpui-component/Cargo.lock`) does not list `collab`, `collab-derive` or `loro`; build from the Pulsar-Native root until it is regenerated. `tools/workspace_hack` has no entries for the new crates (they build fine without; the hack only unifies features). | open |
| 8 | Not done yet: `ui::replication` (1,791 lines, used only by `crates/editor/ui_multiplayer`) is still in place and is deleted with the engine phase when `ui_multiplayer` moves to `engine_collaboration`. | open, engine phase |
| 9 | Loro measurements still owed (S2): allocation bounds on crafted input beyond the 2,000-round mutation test in `tests/text.rs`, large-file memory and time, dependency size, and Loro's own undo manager for text. Text undo is therefore not offered (`TextDoc` has no `inverse`); state undo is. | open |
| 10 | Studio-session transport (P6): the protocol is transport-free (`Host::recv`/`Client::recv` take bytes) and the demo drives it over an in-process queue; no TCP or Studio adapter exists. The `tcp` feature is a placeholder. | open, engine phase |

## 14. As built (UI repo, 2026-12-16)

| Phase | Where | Verified by |
|---|---|---|
| P0-P3 core | `crates/ui/wgpui-component/crates/collab` (+ `collab-derive`) | 109 authority, 101 protocol, 107 replica, 11 convergence (7.4 s soak), 87 ids/schema, 120 state document, 67 wire, 9 session tests |
| P4 UI binding | `ui::collab` (feature `collab`): `CollabHub` (state session: bind inputs, create, edit, undo/redo, presence, leases, status), `RemoteFieldMarker`, `Link` | 14 gpui tests with real `InputState`s in real windows against a real `Host` |
| P5 text | `collab::text::TextDoc` (feature `text`, Loro) and `ui::collab::TextHub` (a multi-line input becomes minimal splices; caret kept through remote edits via Loro anchors) | 13 collab tests (hostile bytes, bounds, snapshot, late joiner, 40-seed cut/loss/reorder soak, 3,000-seed soak ignored by default: passes in 330 s) and 5 UI tests |
| P6 recovery and undo | `DocReplica::undo/redo/stats`, `DocumentAdapter::inverse` (state documents) | 11 undo tests; the resync paths are in the convergence soak |
| Example | `examples/collab_demo.rs` (three participants, a state session and a text session, cut/reconnect, rough network, undo): `cargo run -p ui --features collab --example collab_demo`, headless check with `-- --selftest` | self-test: 10 checks, exit 0 |

Run all of it from the Pulsar-Native root with the shared target directory:
`cargo test -p collab --features text --offline` and `cargo test -p ui --features collab --offline --lib collab::`.

Bugs found by the test suites during the build are in issues 2 and 5; the one found by the text soak (a snapshot dropped unconfirmed local edits of a commutative document) is fixed in `DocReplica` (they are re-applied after a restore).

Next: the engine phase (section 11): D4 (stable-id mapping or entity bits) must be confirmed first.
| 11 | **D4 decided (2026-12-16): the scene adapter identifies objects by SceneDB entity bits**, not by separate stable ids. Consequence to resolve first: `ObjectId` is `(owner u32, n u64)`; entity bits are allocated by each SceneDB, so two participants creating entities at once can collide, and the plan's no-id-rewriting rule (6a) needs the allocator to be partitioned per participant or the authority to assign bits. Checked in the SceneDB survey below before any adapter code. | decided; allocator question open |
| 12 | **Entity bits: what the SceneDB survey shows (2026-12-16).** `Entity` is `index (low 32) + generation (high 32)`, handed out by each `World`'s own slot free-list (`spawn`, `spawn_tracked`); the public `World` surface has `spawn`/`despawn` but no spawn-at-given-bits call (`Entity::from_bits` only rebuilds a handle). Two participants spawning at once would therefore pick the same index. Working design that keeps entity bits as the one id: **the authority allocates.** A create is a request (`CreateRequest{class, init, token}`), the authority spawns, and the accepted op carries the resulting bits; the creator's optimistic entity is a local placeholder mapped to the real bits when the confirmation arrives (the one place 6a's provisional-id rule is relaxed, creates only; every other op names an entity by the authority's bits). This needs from SceneDB: a way to adopt bits on a replica (spawn at exact index+generation, which `Snapshot` restore already does internally) and an ordering/validation guard on `Delta::apply`. Not started: confirm the design before the engine crate is written. | decided: A (2026-12-16) |
| 13 | **Option A, first SceneDB finding (2026-12-16).** SceneDB already has the "adopt bits" half: `Snapshot::restore_to_world` and `Delta::apply` spawn entities at their exact index+generation through the world's replicated-spawn path, and the docs state handles are shared verbatim between peers. So the SceneDB additions shrink to: (a) expose that spawn path as a public call for one entity (so the scene adapter can apply a single authority-confirmed create), (b) the ordering and validation guard on `Delta::apply` (one frame number per delta, reject a gap or repeat, validate every field before the first write). Still to check before coding: whether the replicated-spawn call can be exposed without the whole `Delta` machinery, and what `Delta::apply` does on a bad field today (partial write). | next step |
| 14 | **SceneDB needs no change for option A (2026-12-16, read from `scenedb_api/src/replication.rs` and `scenedb_impl/src/replication.rs`; no code run).** (1) Ordering: SceneDB leaves frame ordering to the caller on purpose and a test (`delta_apply_does_not_protect_against_out_of_order_frames`) pins that; the collab replica already applies each document's ops strictly in the authority's sequence, so the guard I planned would duplicate it and break that contract: dropped from the plan. (2) Adopting bits: a one-entity `Delta{spawned:[(entity, archetype blob)]}` applied with `Delta::apply` already spawns at the exact index+generation, so the scene adapter needs no new public spawn call. (3) Trust: clients never send deltas; they send collab ops (intents). Only ops the authority accepted are applied on replicas, so `Delta::apply` evicting an existing occupant of a slot is reachable only from the authority's own stream. Still unverified: whether a failed `Delta::apply` can leave a partial write (the adapter's `apply` must be all-or-nothing, so it validates before applying and captures the old field bytes for `revert`), and the cost of building a one-entity `Delta` per op. | open, verify in the adapter tests |

## 15. Engine phase design (2026-12-16, written while building it)

**Finding that changes decision A's mechanics.** The level editor addresses every object by a stable string id (`EditorObjectId`, `world.entity_for(&id)`, `StableId`), not by entity bits. `SpawnObject` takes a caller-chosen `stable_id` and `unique_stable_id` enforces uniqueness. A scene document therefore needs no entity bits on the wire, and SceneDB's verbatim-bits sharing is not needed for the editor. The creator mints a participant-namespaced id (`u<participant>-<counter>`), the authority checks uniqueness (`Exists` rolls the creator back), and nothing is remapped. This keeps A's goal (no collisions, one allocator for the id space: the namespace is the allocator) without a placeholder round trip. Entity bits stay local to each peer. Recorded so you can overrule it; the entity-bits work remains available for the SceneDB-level replication of game worlds.

**Seam.** `execute_command` is the single write path; it already captures a before/after state for the affected ids (`capture_history_subset`). A replicated edit is the field-level diff between those two states, so every command, plugin `Extension` command and gizmo drag replicates with no per-kind code (the repo's zero-central-type-knowledge rule).

**Document model.** A scene is a set of node JSON values `{object fields…, components:[{class_name, enabled, data{__instance_id,…}}]}`. Ops are edits by path (`name`, `transform/position`, `props/<key>`, `components/<instance id>/data/<pointer>`), structural edits (create, remove subtree, reparent with cycle check, add/remove/move component), applied atomically in a batch. Component identity is `__instance_id`, never an index. Tags map path prefixes to policy (default shared; editor-only keys local; selection is presence).

**Crates.** `engine_collaboration` (crates/editor): `SceneAdapter<B: SceneBackend>`, wire ops, tags, a test backend; depends on `collab` and `serde_json` only. The bridge to the live `World` lives in `ui_level_editor::collab`. Transport and the multiplayer screen: `ui_multiplayer`.

## 16. As built (engine phase, 2026-12-16)

| Part | Where | State |
|---|---|---|
| Scene document | `crates/editor/engine_collaboration`: `SceneAdapter<B: SceneBackend>` (a `DocumentAdapter`), wire `SceneOp(Vec<Edit>)`, `Tags`, `path`, `diff`, `MemScene` test backend | 31 unit tests and 16 session tests (3 users, seeded cut/loss/reorder network, role and tag enforcement, hostile ops, snapshots, undo, drag coalescing); the 2,000-seed `scene_soak` (ignored by default) passes in 27 s |
| Live scene | `ui_level_editor::scene_edit::collab::LiveScene` (a `SceneBackend` over the SceneDB world) | writes only what differs: a remote move rewrites a transform; a component keeps its entity (`pulsar_world_registry::write_record_value`, new) unless its class, id or place changed |
| Session | `ui_level_editor::core::collab::LevelCollab`: host or guest, sans-IO, `capture`/`record`/`pump`/`undo`/`redo`, selection as presence; TCP wires (`tcp.rs`, non-blocking, length-prefixed, 4 MiB frame cap, join token) | 9 tests on two real SceneDB worlds (`scene_edit/tests/collab.rs`): join with components, edits both ways, in-place component write (the instance keeps its entity), subtree delete and own-undo, undo leaves the other user's edit, host undo/redo, simultaneous edits to different fields, namespaced ids, and a real TCP session (a wrong token never joins) |
| Editor hooks | `SceneDomain::collab`; `execute_command` and `record_gizmo_drag` record the diff of the objects they touch; `undo`/`redo`/`can_*` become the participant's own while a session is open; the panel poll pumps the session | the record/undo/pump hooks are exercised through `LevelCollab` by the tests above; the `execute_command`, `record_gizmo_drag` and panel-poll call sites themselves are only typechecked (no editor run) |
| Tools | `level_editor_collab_host`, `_join`, `_leave`, `_status` (MCP/AI tools, `ai/tools/collab.rs`) | typechecks; not run |
| Ids | `pulsar_scene_model::set_id_namespace`: generated ids get the participant prefix `u<pid>-` while a session is open | tested |

Changes to the `collab` crate made for this phase: `DocumentAdapter`, `SceneBackend` and `Authenticator` require `Send` (a session lives behind a mutex in the editor state); `Host::submit_local_applied` (the host's own edit, already made to its world: checked, ordered, broadcast, not applied twice); `DocReplica::local_applied` now joins the participant's undo history.

**How an edit travels.** A command runs and changes the world as before. `execute_command` read the nodes of its scope before and reads them again after; `engine_collaboration::diff` turns the two into field-level edits (everything under a local tag, such as `props/__editor`, is dropped); the replica queues them as one op and sends it; the authority validates it against tags and roles, orders it and tells everyone; each replica applies it into its world through `LiveScene`. A refused edit is rolled back from the undo captured at the same time.

**Undo in a session** is the participant's own and field-level: it takes back what they did and leaves other people's edits to the same object (the `undo_only_takes_back_my_edit` test). The editor's snapshot history is not used while a session is open and is cleared when it ends.

**Decided on the way (flag to the user):** (1) scene objects are addressed by their stable string id, not entity bits (section 15); (2) the host's authority doc is the host's own world (no twin copy), its own edits go through `submit_local_applied`; (3) a join token; the direct connection is encrypted only once `control.rs` uses the secure constructors (gap 21, section 17.7), until then run it inside a VPN or trusted network.

### Known gaps and open items (engine phase)

| # | Item | Impact |
|---|---|---|
| 15 | Edits that bypass `execute_command` are not recorded. Closed: the placement drop (`finish_active_placement`) records itself, and the host broadcasts a digest within a second of a world change no recorded edit or remote op explains (`LevelCollab::note_revision`), so a guest that differs resyncs. Closed in section 18 (2026-12-17): a guest's direct edit is shared (the net thread's watcher does it for both sides; a host digest that arrives first is ignored while an edit waits), sibling order is a replicated, undoable `MoveSibling` op, and a plugin's component data travels as the elements that differ (bounded; see 18.3). Still open: a plugin that writes the world without the change journals (nothing to detect). | residual, see 18 |
| 16 | Closed: opening another level leaves the session (`set_current_scene` with a new history calls `stop_collab`, logged); Play is refused while a session is open (`begin_pie` shows a notification). | done |
| 17 | Closed: one Collaboration window (`ui_multiplayer`) starts, joins and ends everything (see "One window" below). The old `ui::replication` bridge is still wired in that window, because the hosted Studio session delivers its `StatePatch` through it; the pulsar-relay never carried `ReplicationUpdate` (its protocol has no such message), so over the relay that bridge was inert. Retiring it needs the Studio server's side decided. | Studio decision |
| 18 | Remote selection is drawn in the hierarchy (a colored dot per participant) and in the viewport (`ui/viewport/remote_selection.rs`: a colored name tag at each object's world position, projected by `HelioRenderer::project_world_point`; the controls signature carries the pixel positions so the panel repaints when the camera moves). This row is stale: the name tags were removed in the third pass and the object's shape is outlined in the participant's color by the renderer (`RemoteSelected`, the mask's `MASK_OWNER` target; gate `render_acceptance::what_another_participant_selected_is_outlined_in_their_color_and_ours_stays_yellow`). Not yet seen in a running editor, and the gate was not run in the 2026-12-17 pass. | done in code; GPU run owed |
| 19 | `LiveScene::read` encodes an object's components every call (each op reads once). Measured nothing yet; a large component list under a 25 Hz drag may cost. A per-component dirty check is the fix if it shows. Measured 2026-12-17, see 18.4. | measured |
| 20 | `set_id_namespace` is process-wide per `pulsar_scene_model` copy: a plugin DLL with its own copy mints un-namespaced ids (`Exists` reject rolls the edit back, never corrupts). | linked mode is fine |
| 21 | Transport security, as built in `core/collab/{secure,udp}.rs` and `tcp.rs` (section 17.7): the direct connection has a PSK-authenticated X25519 handshake, ChaCha20-Poly1305 records, per-participant credentials with revocation and a UDP pose lane with TCP fallback. **Not yet reachable from the editor**: `control.rs`/`mod.rs` still call the plain `listen`/`connect` and `TokenAuth` still checks the token in the (now encrypted) Hello; moving them is the open step (17.7). The relay path is unchanged (TLS to the relay, token inside). A PSK exchange is not a PAKE: a short custom token can be guessed offline from a recorded handshake. | wire the constructors; before use outside a trusted network |
| 22 | The standalone UI workspace lockfile and `workspace_hack` do not list `collab`, `collab-derive`, `loro` (issues 7-10 above). | housekeeping |

### How to run the engine-phase tests

`engine_collaboration` (debug, fast): `cargo test -p engine_collaboration --offline` (add `-- --ignored` for the 2,000-seed scene soak).

The live-world tests are in `ui_level_editor`, which does not link in debug (`LNK1189`, `.agents/BUILD_LESSONS.md`); run them in release with the implementation libraries built by the same selection:
`cargo test --release -p ui_level_editor -p profiling_impl -p scenedb_impl --features scenedb_impl/gpu,scenedb_impl/telemetry --offline -- collab --test-threads=1`.
Set `COLLAB_DEBUG=1` to print the first handshake rounds.

Bugs the live-world tests found that the `MemScene` tests could not: a node without `children` does not deserialize as a `SceneObjectData` (every join silently looped on resync); `touched` checked that an object exists, but a local edit is recorded after it ran, so a delete was refused (existence is now `apply`'s check only).

### Panel and gap closing (second pass)

- `core/collab/control.rs`: `host`, `join`, `leave`, `status`, `new_token`, shared by the panel and the tools.
- `workspace/panels/collab.rs`: `CollabPanel` (panel name `collaboration`), added to the right dock's bottom tabs in `ui/panel/workspace_sync.rs`. It polls `status()` through a frame pump and repaints only when that changes. It shows the endpoint, the host's token with a Copy button, the people with their colors, the last error, and Leave / Stop hosting.
- `collab::Host`: `presences`, `set_local_presence` (the authority's own selection reaches guests, and guests' reach the authority) and `broadcast_digest`.
- Tests added to `scene_edit/tests/collab.rs`: the digest repairs an unrecorded host edit, a recorded edit costs no digest, and everyone sees everyone's selection.

### One window (Multiplayer window + scene session)

The Multiplayer window is the one place to start, join and end a session; the Collaborate dock panel is only a status glance with a button into it.

- **Over the relay.** `pulsar_studio_client::ClientMessage::CollabFrame { session_id, peer_id, to_peer_id, lane, data }` and `ServerMessage::CollabFrame { from_peer_id, .. }` carry the `collab` protocol's frames (base64) inside the relay session the window already holds. `pulsar-relay` routes them (`relay_collab_frame`): a guest's frame goes to the host only (a guest's `to_peer_id` is ignored: the host is the authority); the host's goes to the named guest or to everyone; over 4 MiB of text is refused. The relay does not look inside. Requires the new relay build; an older relay refuses the unknown message.
- **Host.** In a session, the Session tab has a "Shared level" card: **Share open level** starts the scene session on the open editor (`core::collab::host_over_relay`, password = the session password) and offers it to everyone (an empty `CollabFrame`, again to each peer that joins later).
- **Guest.** The card says when the host has offered a level and has **Join shared level** (`join_over_relay`). Joining replaces the guest's open level, so it is never done unasked. A guest sees the host's selection and edits as before.
- **Direct (LAN).** Without a relay session, the connection form has a "Direct connection (LAN)" card: host the open level on the port in the server field, or join an address:port, with the password field as the token. Still the plain framing until the secure constructors are wired (gap 21): a trusted network or VPN.
- **Ending.** Disconnecting, being kicked or the relay closing ends the scene session with it; **Stop sharing** / **Leave level** ends only the level and keeps the session (chat, files).
- **Where it is.** `core/collab/relay.rs` (`RelayLink`, `RelayClientWire`, `RelayHostWire`: plain queues, so the async window and the editor's tick meet without sharing state; a guest's first frame makes its connection on the host, `PeerLeft` closes it), `core/collab/control.rs`, `ui_multiplayer/src/scene_share.rs` and `components/scene_card.rs`.
- **Tests.** `relay.rs` unit tests; a live-world test over two linked `RelayLink`s (`a_session_runs_over_relay_links_and_ends_when_the_relay_does`); the relay's routing tests (`rendezvous::collab_frame_tests`); a serde shape test in `pulsar_studio_client`.
- **Smoke test.** `a_level_is_shared_through_a_real_relay` (ignored unless `PULSAR_RELAY_URL` is set; run a relay with `PULSAR_HTTP_BIND=127.0.0.1:18080 PULSAR_JWT_SECRET=<32+ chars> PULSAR_QUIC_BIND=127.0.0.1:14433 PULSAR_UDP_BIND=127.0.0.1:14434 pulsar-relay`, then `PULSAR_RELAY_URL=ws://127.0.0.1:18080` and the release test command above) joins a host and a guest to a real relay session over WebSocket and checks join with components, edits both ways, selection and a guest leaving. It uses the window's glue by copy, not the window.
- **Two editors, driven through the window.** Two release editors and a local relay: create a relay session in one, join from the other with the pasted id and token, Share open level, Join shared level. It found two bugs. (1) The relay listed a session's participants in map order, and clients take the first to be the host, so a guest could show the host's controls (`list_peers_host_first`, test `the_host_is_always_listed_first`). (2) A change of someone else's selection did not redraw anything (`Pump::presence_changed`). Live results of that run: deleting an object in either editor reached the other; the guest's undo took back only its own delete (the host's earlier delete stayed); a guest rename replicated while it was typed; the viewport name tags showed in both editors. Three more bugs: (3) the hierarchy's "only the selection moved" path flipped `is_selected` but never refreshed the others' colored dots (fixed, not yet re-checked live); (4) the viewport tags took the renderer lock with the scene held, in a blocking `lock()` on the UI thread, and the host editor hung for good (a lock-order deadlock with the render thread, which takes the renderer every frame): the tags now read positions with the scene released and use `try_lock`, keeping the last frame's tags when the renderer is busy; (5) typing a number in a Properties field did not change the value in my driven run (not traced; the same field renamed fine).
- **Not covered.** The window itself (its card, buttons and offer flow) has not been run; the Studio-hosted session has no `CollabFrame` (its server is separate), so scene sharing there is not available.

### What other people look like in the editor (2026-12-16, third pass)

Only four things show another participant: the colored dot in the hierarchy,
and in the level viewport an **editor camera** and an **outline** (nothing
else: no mouse pointer, no name tags on selected objects). In a text field
they show as a **caret**.

- **Camera.** `Presence` gained `look: Option<[f32; 2]>` (yaw, pitch; the
  position rides in `pointer`, whose meaning is now "where this participant is
  in the world"). The viewport shares its camera from `apply_tool_requests`
  (`LevelCollab::set_view`, at most 10 a second, only when it moved). The
  others draw it in `ui/viewport/remote_selection.rs` as a screen-space camera
  body with a lens pointing the way it looks, in the sender's color, with the
  name. It is an overlay (`GpuRenderer::project_world_point`), not scene
  geometry: it costs a handful of elements per participant and no GPU work.
- **Outline.** `Selected` stays the local selection. `RemoteSelected { color }`
  (pulsar_scene_model) marks what another participant selected;
  `LevelCollab::selections` is applied to the world in
  `SceneState::show_remote_selections` whenever presence or the scene changed.
  It derives the `object_remote_selected` row (`0x80RRGGBB`, high bit so black
  is a color). The mask gained a second target, `MASK_OWNER` (`R32Uint`,
  `helio_frame_api::selection`): each drawer (meshes, sprites) writes 1 for the
  local selection (which wins) or the remote color next to the depth; the
  outline takes the line's color from the owner at the nearest selected texel.
  Cost: one more mask target and one more row read per drawer; nothing when no
  remote row is set (the outline idles on both liveness reads). The local
  outline is unchanged: yellow.
- **Caret.** `InputState::set_remote_carets(Vec<(color, byte offset)>)` draws
  2 px carets in each participant's color; the Properties panel shares its
  Name field's caret (`LevelCollab::set_caret`, `carets_in`) and shows theirs.
  Other text fields need the same two calls; the field key is a hash of the
  field's name plus the object.
- **Gate:** `plugins/installed/tests/render_acceptance.rs`
  `what_another_participant_selected_is_outlined_in_their_color_and_ours_stays_yellow`.
- **Open:** a participant's camera is an avatar (hologram head, view plane, laser, name tag; `.agents/RENDER_GRAPH.md`, "The editor markers"); only the
  Name field shows carets; the scene-inventory architecture gate had three
  failures not from this work (world_ext / new_state statics, two renderer
  `World::query` calls) when this was written.

## 17. The net thread and the state-sync core (2026-12-17)

Why: the session ran on the UI thread. An 8 ms gpui timer took the whole `LevelEditorState` write lock and ran
protocol decode and encode, host authority work, remote ops into the World, a whole-scene scan (`settle`) and the
presence hashing. An edit took about 150 ms (measured through MCP, which is quantised to about 30 ms per call) and
drags were jumpy. Constant tuning (coalesce, glide delay, scan gap) changed nothing, so the cause was where the work
ran. Now nothing of it runs on the frame loop.

### 17.1 Layers

| Layer | Where | Knows |
|---|---|---|
| Hot state replication | `crates/core/pulsar_state_sync` | nothing of editors, scenes, transports or JSON; generic over a key (`u64`, `String`) and a `Schema` of quantised lanes |
| Structural replication | `collab` + `engine_collaboration` (unchanged semantics) | authority, Role/Policy/Mode/Rate/Merge, JSON node ops, undo |
| Editor session | `ui_level_editor::core::collab` (`core.rs` the net loop, `watch.rs` journals, `shared.rs` cells, `mod.rs` the `LevelCollab` handle) | the level, the world, selection, presence |

### 17.2 `pulsar_state_sync` contract

- **Model.** A sender holds the latest value of each keyed entity (`set`); a receiver is told each new value
  (`receive` sink) and can interpolate (`Interp`). It is a state channel, not an event channel: only the newest value
  matters, nothing is queued per entity.
- **Reliability class.** Lossy and unordered carrier (a datagram). Redundancy is by construction: every frame carries
  every entity still different from the peer's *acknowledged* baseline, so a lost frame costs nothing but the next
  frame carrying the difference again (resend pacing 60 ms per entity, `resend_us`). A frame older than one already
  seen can never overwrite a newer entity version (per-entity newest-wins). Structural facts (create, delete,
  reparent, components) do not use it: they use the reliable ordered path.
- **Compression.** Fixed-point lanes (`Lane{step, wrap}`; transform: position 1/2048 m, rotation 360/65536 degrees
  with wrap, scale 1/4096), delta against the acked baseline with zigzag varints, per-entity version history (8) at
  the receiver with a zero-baseline fallback when the baseline is too old, keys interned per link (a definition rides
  every frame until acked), ack and 32 bit ack-bits piggybacked, an ack-only frame only when entries arrived.
- **Cost.** Per tick O(entities that changed or are due), no allocation per entity after warm-up, no JSON, encode
  stops at an exact byte budget (the editor uses 1180 bytes per datagram, 6 frames per peer per step). Decode is
  bounds-checked and never panics (fuzzed: 30,000 random frames and every truncation and bit flip).
- **Bounds.** 4096 entries per frame, 64 frames in flight per sender, 8 versions per entity, 256 byte keys.
- **Interest hook.** `build(..., allow: FnMut(&K) -> bool)` filters what a peer is sent; relevance and priority
  policies sit above it.
- **Ids, ordering, authority.** Keys are caller ids (the editor uses the object's stable id). The core has no authority
  concept: the caller decides who may `set` a key and what a received value means. The editor sends a pose only for
  objects its own user is moving, and ignores received samples for objects it is moving itself ("local edit wins").
- **Interpolation.** `Interp` renders about 35 ms behind the newest sample (two 60 Hz intervals), holds the last
  sample 120 ms, then settles exactly on it. Angles take the short way round. There is no extrapolation: past the
  last sample the value holds (the cap is zero).
- **Measured** (`tests/net_sim.rs`, deterministic LCG, simulated clock, a lossy/duplicating/reordering/jittering link):
  state converged to the quantised truth for 6 seeds at 5 to 30 % loss, 5 % duplication, 40 ms jitter, 300 entities;
  an idle acked link sends 0 bytes; bandwidth with random-walk motion of up to 10 cm per frame (a hard case), headers
  and acks included: 100 moving entities at 60 Hz = 50.7 kB/s up (8.4 B per entity per frame), **1000 moving at 60 Hz
  = 496 kB/s at 0 % loss and 499 kB/s at 10 % loss** (8.3 B per entity per frame). Slower, steadier motion compresses
  further; these are not tuned numbers.

### 17.3 The editor session

**Threads.** One net thread per session, a registered service (`editor_task_queue::spawn_service`, category
`collab`, role Io, heartbeat 3 s, profiler scopes `collab::net::{tick,recv,decode,host_step,encode,send,apply,detect,
interp,marks,decode_pose,record,undo}`). It owns the transport, the Host or Client, the replica and the pose
endpoints. It steps in a loop: after any activity it keeps stepping and yielding for 40 ms, idle it sleeps in
`park_timeout(500 us)`, and the UI unparks it when it queues a command. No timer loop on the UI side: the UI drain is
woken by the net thread through a one-slot channel (`wake_channel`), with a 100 ms fallback so an opened or closed
session is noticed.

**World access.** There is no copy of the scene. The net thread uses the same `SharedScene` (`Arc<RwLock<SceneDb>>`)
the editor and renderer use, through `LiveScene`, never through `LevelEditorState`. Remote ops are written with
`write_node` under a write lock held for that one write; interpolation writes and selection marks use
`try_write_for(2 ms)` and skip the step if the renderer holds the scene (counted as `scene_lock_skips`; the next step
carries newer samples). Local changes are found with the world's change journals: a `Watch` opens a cursor on
Transform, Name, Visibility, RenderProps, Parent, StableId, ComponentMeta and every registered class, reads them only
when `world.revision()` moved (free otherwise, O(changes) when it did), and keeps an entity-to-id index so removals
can be named. The net thread's own writes call `collect` before and `discard` after, inside the same lock hold, so
they are never read back as local edits. A journal overflow rebuilds the index and arms a host digest.

**Edit paths.**

| Local change | Path |
|---|---|
| Recorded command (`capture`/`record`) | `Cmd::Record` through a bounded channel (1024, with a 65,536 overflow deque on the handle), one undoable op, as before |
| Transform changed with nobody recording (gizmo drag, tool) | pose samples at 60 Hz through the state-sync `Endpoint`, in `Frame::Pose` (lossy lane); once it has rested 300 ms, one exact `Set transform` op for all rested objects (up to 200 edits per op), not an undo step |
| Name, visibility, props, parent, instance data, component add/remove, create, remove with nobody recording | debounced 120 ms into absolute `Set`/`Reparent`/`Create`/`Remove`/`AddComponent`/`RemoveComponent` edits, not undo steps |
| Selection, camera, caret | latest-value cell, paced by the replica pacer (camera and caret 60 Hz, selection at once) |

A drag recorded at release is one undo step (the stream is not a step). The host forwards a guest's pose frames to the
other guests re-encoded against each peer's own baseline.

**UI side.** `LevelCollab` is a handle: `capture`/`record`/`undo`/`redo` queue a command, `set_selection`, `set_view`
and `set_caret` write a cell, every reader (`people`, `selections`, `views`, `carets_in`, `can_undo`, ...) reads an
immutable `Arc<Snapshot>` the net thread replaced, and `pump()` swaps out a small `OutBox` of flags (structural,
moves, selections, carets, views, rejected, resynced, connected, error). `SceneDomain::pump_collab` is now: take the
handle with `try_lock`, `pump()`, bump the revision (moves are noticed at most every 100 ms), and for structural
changes set `pending_selection_sync` and request the construct-pump rescan. The poll loop takes the state with
`try_write` and retries in 2 ms if a frame holds it. Removed from the UI thread: transport, decode, encode, host
authority, remote-op application, `settle`'s whole-scene scan, `stream_moves`, `show_remote_selections`, the glide.

**Frame safety.** Nothing the UI calls blocks on I/O, the net thread, or a scene lock for more than a read. Queue
bounds: commands 1024 (+65,536 overflow, oldest dropped and counted `command_overflow`), outbox coalesced flags,
rejected list bounded by edits in flight, pose frames 1180 B and 6 per peer per step, pose endpoints 64 frames in
flight, relay link 4096 frames, TCP outbox 32 MiB (tcp.rs, unchanged). Lossy data is dropped and counted
(`lossy_dropped`); reliable data backpressures. Nothing is written to disk.

**Counters and ping.** `level_editor_collab_status` returns a `net` object: steps, ops in/out, bytes in/out, pose
frames/bytes/samples, lossy dropped, interpolating objects, interpolation writes, command queue depth and overflow,
RTT (a `Ping` every 500 ms, guests only) and half of it as the one-way estimate, last and max step in microseconds,
scene lock skips, detected edits, journal overflows.

### 17.4 Testing

Manual mode: a session that is not `spawn`ed is stepped by `pump()` on a clock set with `set_clock`, so the protocol,
detection, pose stream and interpolation are deterministic (`scene_edit/tests/collab.rs`). The old tests that drove
`stream_moves`, `settle`, `note_revision`, `glide` were ported to the new behaviour. The 50-object test
`a_selection_of_fifty_objects_costs_one_op_per_chunk_and_stays_bounded` asserted `stats.poses == stats.ops * 50`, which
no longer describes the system (a drag is not ops); it is replaced by
`a_selection_of_fifty_objects_streams_as_poses_and_commits_as_one_op`, which asserts the paced pose frame count, the
datagram budget and that the rested selection is one op. `scene_edit/tests/collab_net.rs` runs two sessions on real
threads over loopback TCP and measures a 60 Hz constant-speed drag both ways (it prints `LATENCY ...`).

### 17.5 Status of verification (read this before trusting it)

- Run and passing: `pulsar_state_sync` (10 tests); `collab` with `--features text` (all suites, including a new Pose
  frame round trip; the camera pacing tests and the frame-tag test were updated for the 16 ms camera gap and the new
  tag 24).
- Compiles: `cargo check --offline --release -p ui_level_editor` and the same with `--tests`.
- **Not run**: the `ui_level_editor` tests (the ported collab tests, the real-thread loopback tests, the latency
  harness). The prescribed build failed with `failed to remove file ...\release\profiling_api.dll` because the lead's
  two editors hold that DLL, and the editors were not to be stopped. No latency number from this design has been
  measured; none is claimed. The only "before" figure is the 150 ms reported through MCP.
- Not observed live: nothing was run in an editor.

### 17.6 Not done, and what games still need

Built since (17.7): authenticated encryption and a UDP lane for direct connections, not yet called by the editor. Not done here: the NAT and firewall behaviour of that lane cannot be verified from this machine; an
extrapolation cap (the value holds); guest-side direct edits made by a plugin that bypasses the journals; the
initial journal indexing is one pass over the scene on the net thread under a read lock; Windows timer resolution can
add up to a timer tick to the first packet after a long idle (the 40 ms hot window hides it during activity); the 16 ms
`lifecycle.rs` status poller still runs while a session is open.

For a game server and client the same crate carries entity state; what remains: interest management (priority,
distance, relevance sets; the `allow` hook is where it plugs in, SceneDB's `RelevanceSet` is the vocabulary to build
on), client-side prediction and server reconciliation for owned entities (the receiver reports acked versions; the
reconciler is not built), snapshots tied to a server tick instead of a send timestamp, per-property policy on the
lanes (today one transform schema), delta compression of non-numeric fields, bandwidth budgets per peer, and an
unreliable-sequenced transport.

### 17.7 Transport security and the UDP lane (2026-12-17)

Files: `core/collab/secure.rs` (handshake, records, credentials), `udp.rs` (datagram lane), `tcp.rs` (the connection that uses both; `tcp/tests.rs`). `secure` and `udp` are declared from `tcp.rs` with `#[path]` so `collab/mod.rs` is untouched. The only dependency added is `ring` 0.17 (already in `Cargo.lock` through rustls, and in the offline registry); no primitive is implemented in the repository. `aes-gcm`/`chacha20poly1305`/`snow` are not in the lockfile.

- **Handshake** (Noise-style NNpsk, composed from ring): client hello (credential id, ephemeral X25519, nonce), server hello (ephemeral, nonce), client proof, server proof. Keys come from HKDF over the DH output, salted with the secret, bound to the transcript hash. Proofs are HMAC-SHA256 verified in constant time. The secret never crosses the wire; fresh ephemerals make a recorded handshake or record stream useless (replay); keys are forward secret against later disclosure of the secret. Handshake messages are fixed size, unread beyond 96 bytes; a handshake not done in 5 s is dropped; at most 8 connections may be mid-handshake.
- **Records**: `u32 length | ChaCha20-Poly1305(lane, payload)`, length as associated data, per-direction counter as nonce. An edited, replayed, dropped or reordered record closes the connection. Buffering is bounded by one record (4 MiB) plus one read; 8 MiB is read per connection per poll.
- **Identity**: `Roster` (host side, a cloneable handle from `TcpHostWire::roster()`): `issue(name)` returns `pc1.<id>.<secret>` for one participant, `revoke(id)`/`revoke_name`, `set_shared_token(None)` switches the shared token off. A revoked credential is refused and its open connection closes at the host's next `accept()`. `TcpHostWire::identity(conn)` is the proven id. A leaked credential impersonates only its own participant. **Not done**: binding the credential's name to the protocol Hello name (`TokenAuth::authenticate` in `mod.rs` would compare it) and a host-controls button for issue/revoke; the existing `kick` works unchanged.
- **UDP lane**: datagrams `sid | seq | AEAD(kind, payload)`, keys derived from the TCP handshake (one per direction), at most 1200 bytes (1167 payload). Accepted only if newer than any accepted before (checked before decrypting), so late, reordered, duplicated and replayed datagrams drop. Lossy frames take UDP while an authentic datagram arrived within 3 s; the client probes every 250 ms for 2 s, keeps alive each 1 s, retries every 5 s after giving up; when the lane is down or the frame is too big the frame takes the TCP lossy lane. The host follows a client whose address changed (NAT rebinding); an on-path attacker replaying a newer captured datagram can at worst redirect the UDP replies until the real client's next datagram.
- **Tests** (all in `ui_level_editor`, filter `collab::tcp`): secure.rs: success, wrong token, impostor host, replayed hello/proof, bit flips of every record byte and every handshake bit, reorder/drop/replay, oversize declarations, credentials and revocation (also mid-handshake), roster bound, fuzz of the parsers. udp.rs: round trip, MTU, 20% loss + 15% duplication + 25% reordering (strictly increasing, nothing twice), blocked path then recovery, quiet lane, tamper/replay/late/reflection/foreign session, NAT rebinding, 20,000 garbage datagrams. tcp/tests.rs over real loopback sockets: frames both ways, queued-before-handshake order, 3 MiB frame, wrong token, a recording proxy proving the token and payload are not on the wire, a flipped byte, a replay, garbage/truncated/oversized input, stalled handshakes, flood bound, credentials and revoke, kick, UDP use, TCP fallback with no host UDP and with a black-holed path, forged datagrams at the host.
- **To make it live** (files outside this change): `control.rs` `host` builds `Roster::new(Some(&token))`, calls `listen_secure(addr, 16, roster, true)`, keeps `wire.roster()` for the controls, and `join` calls `connect_secure(addr, timeout, token_or_credential, ClientOpts::default())`; `mod.rs` re-exports them; the `#[allow(dead_code)]` in `tcp.rs` goes. `TokenAuth` keeps working unchanged (the token inside the encrypted Hello). The relay's `RelayLink` is not changed here: it has TLS to the relay but no end-to-end encryption between participants, and no UDP.
- **Unverified**: NAT traversal and firewalls (loss, reordering and a blocked path are simulated, not real networks); a mixed-version host and guest; behaviour in a running editor (nothing is wired to the editor yet); Windows-specific UDP reset behaviour is handled (`ConnectionReset` ignored) but only exercised on loopback. A PSK exchange is not a PAKE (offline guessing of short custom tokens); no certificate or key pinning.

### 17.8 The game layer of `pulsar_state_sync` (2026-12-17)

What 17.6 listed as missing is built in the crate, additively (the editor's `Endpoint`, `Interp`, `StateSender` calls are
unchanged; the frame header gained a tick varint and each entry a flag bit, so peers must run the same build). Nothing
here is wired into the editor session. Nothing is written to disk. Every buffer has a bound (frames 64 in flight,
8 versions per entity and per field, 4096-byte fields, 32 inputs, 65,536 pending interest changes, 32 interpolation
samples per entity, 256 unacknowledged inputs in a predictor).

| Need | Where | How it works |
|---|---|---|
| Interest management | `interest.rs`, `Session::update_interest` | `InterestMap` (position, priority, owner per key) shared by all peers; per peer `PeerInterest` with a `Viewer` (enter/exit radius = hysteresis, nearest-N cap, distance falloff, owner boost) and a `RelevanceSet` (`always`, `never`; SceneDB's vocabulary, no dependency). Enter/exit comes back as `Change`s: the host tells the peer about exits on the reliable path. An exit `park`s the entity (it leaves the sender's pending set, so it costs nothing per frame); an entry `resume`s it and sends it in full |
| Bandwidth budget + priority | `sender.rs` (`Select`, `build_with`), `Session` | Per peer token bucket (`rate_bytes_per_s`, `burst_bytes`); a datagram is built within `min(mtu, tokens)` and its true size is charged. Inside a frame entities go by accumulated priority: each frame an entity is due and allowed it gains `weight` (interest weight times group weight), highest first, reset when sent, so a starved entity overtakes. The frame limit is now exact (header included), not soft |
| Tick snapshots | `StateSender::set_tick`, `receive_ticked`, `TickInterp` | Every state carries the tick at which it was *set* (delta from the frame tick, free when equal). `TickInterp` keys samples by tick; a render tick runs at the tick rate on the local clock, steered toward `newest tick - delay_ticks` (slew, snap beyond 30 ticks), so loss, jitter, resends and reordering change when a sample arrives, not where it sits. Capped extrapolation along the last pair; exact settle |
| Prediction and reconciliation | `predict.rs`, `Session::{push_input,take_inputs,last_datagram_input_ack}` | `Predictor<Simulation>`: apply input locally, keep a bounded history; on a server state with its `input_ack`, drop acknowledged inputs, replay the rest on the server state, add (old - new) to a visual offset that halves every `smooth_half_life_s`; snap beyond `snap_distance`, ignore below `deadband`. Inputs ride every datagram redundantly until acknowledged (no retransmit queue); the server's `take_inputs` is what advances `input_ack`. The ack used to reconcile is the one of the datagram that carried the state |
| Per-property policy | `Session` groups, `GroupSpec`, `Reliability` | A property is a group with its own `Schema` (quantisation per lane), `Reliable` (resend until acked) or `Lossy { max_sends, refresh_us }` (sent at most `max_sends` times per value, then only refreshed), a weight and a `min_share` of each datagram kept for later groups |
| Non-numeric fields | `fields.rs` | `(key, field)` byte strings, reliable, versioned; against the last acknowledged version only the changed middle is sent (common prefix and suffix lengths). A 1-letter edit of a 52-byte path costs under 24 bytes including headers; full value is the fallback when a delta is not smaller |

**Shared multithreaded access (SceneDB `SharedWorld`).** The crate has no SceneDB dependency; `shared.rs` holds the
seams and a host adapts them (the adapters are in `tests/scenedb_shared.rs`, where SceneDB is a dev-dependency only):

| Phase | Trait / helper | SceneDB call behind it | Lock held |
|---|---|---|---|
| Capture ("what changed since the last snapshot") | `ChangeSource::poll` into a reused `SnapshotBuf` (`Poll::Full` when the cursor lost its place) | `open_change_cursor_coalesced`, `read_changes`, `SharedView::read` | shared gate only; one record per entity however often written |
| Fan out to peers | `par_fan_out` / `Session::set_snapshot` | none (sessions are independent `&mut`) | none |
| Apply remote state | `StateStore::apply(&self)`, `par_apply` | `SharedWorld::write_many` | shared gate, per chunk of 64 writes |
| Interest | `SpatialSource::par_scan`, `par_update_interest` (judged per entity inside the visit, committed per peer in parallel) | `World::par_for_each` | exclusive for the one pass (the only phase that takes the world; queries need `&mut World`) |
| Reconciliation | `par_for_each_mut` over predictors | none | none |

**Verified** (release, this machine, 2026-12-17):

- `cargo test --release -p pulsar_state_sync` without the SceneDB libraries: the original 10 tests and 14 new
  ones in `tests/game_sim.rs` pass (deterministic LCG, simulated clock, a link with loss 10 to 30 %, duplication 5 to
  10 %, jitter up to 40 ms): interest (a peer gets only entities it was ever interested in, and the relevant ones
  exactly; hysteresis, cap, always/never), budget (no 1 s or 100 ms window over `burst + rate * window`, no entity starved,
  near entities refreshed more often), tick interpolation (deviation under 0.02 units from the true path at 20 % loss,
  never backwards; capped extrapolation; exact settle), prediction (with a correct model the error stays under 1e-3
  at 25 % loss; with a hidden force the error is noticed, replayed, smoothed and the visual error ends under 1e-3; a
  teleport snaps; history bounded), per-property policy, fields (converge under 10 to 50 % loss with random edits; deltas
  smaller than full values), decoders never panic (30,000 random datagrams, every truncation and bit flip), and a
  3-peer soak of everything together.
- `tests/scenedb_shared.rs` against a real `World` (5 tests pass, three runs): coalesced capture gives one record per
  entity for three writes each, nothing when idle, a full snapshot when the cursor lost its place; 8 threads apply
  400,000 states with `write_many` while a renderer takes the world exclusively 25 times (worst wait 5 to 11 us), the world
  ends equal to the quantised truth; `par_update_interest` gives the same relevant sets as the single-threaded update
  (except at most 40 ties at the nearest-500 cap) and nothing on a second pass.
- Measured, SceneDB paths, single thread against threads (median-ish of three runs): fan out of 4,996 changes to 16
  peers 9.0 to 9.4 ms against 2.5 to 3.1 ms on 8 threads; interest for 40,000 entities and 8 peers 4.3 to 5.4 ms against
  2.3 to 2.5 ms; reconciliation of 4,000 predictors x 10 rounds with a ~20 step replay 335 ms against 49 ms; capture of
  4,996 changed of 20,000 entities 0.2 ms. **Apply is not faster**: 8 threads with `write_many` 31.6 to 33.8 M states/s
  against 29.3 to 30.0 M/s for one thread with exclusive `get_mut` (a memory-bound loop of 400,000 small writes); what
  it buys is that the renderer is never locked out for more than 64 writes and that several receiving threads can apply
  at once.
- Bytes and CPU (`cargo bench -p pulsar_state_sync --bench replication`; one run, release, 60 Hz, instant acknowledgement, lossless, 9-lane transform; includes the ack datagrams): 1,000 entities all moving at steady velocity **5.9 bytes per entity per snapshot**, random walk of 10 cm per step 8.3, 10 % moving 6.0 per moving entity (0.6 per entity), 10,000 entities with 5 % moving 6.4 per moving entity, idle 0. CPU per 1,000 entities per snapshot, all moving: `set` 69 to 72 us, build 67 to 76 us, receive 96 to 98 us (about 0.23 ms per 1,000 entities end to end); 10 % moving: 9.5 + 6.2 + 13.1 us; idle: 1.9 + 0.9 + 1.0 us. Interest update on one thread: 21 to 25 ns per entity (10,000 entities 0.21 ms, 100,000 entities 2.5 ms per peer).

**Not verified, not built, or traded off:**

- Nothing is wired into the editor session or a game server; no transport (UDP, auth, NAT) exists. The datagram has no
  authentication or encryption.
- No live network: only the deterministic simulated link. Real clocks, NIC batching and real loss patterns (bursts) are
  not exercised; the loss model is independent per datagram.
- Tick time: the render tick steering assumes a fixed server tick rate and a local clock within a few percent; a
  server that changes its rate needs a new `TickInterp`. Ticks are `u32` and do not wrap (388 days at 128 Hz).
- Prediction needs a deterministic `Simulation` shared by both sides; physics with floating point differences across
  CPUs will show as constant corrections (the deadband hides small ones). The server must set each state and call
  `take_inputs` in the same step as it builds the datagram for the ack to be exact. Lag compensation (rewinding the
  server for hit checks) is not built.
- Interest evaluation is O(entities) per peer per evaluation (no spatial grid); 100,000 entities cost the bench's
  number per peer. Run it at about 10 Hz, not per frame. A peer that stops acknowledging keeps its in-flight record
  bounded (64 frames) but is not disconnected by the crate.
- A `Lossy` value can stay missing up to `refresh_us` (plus a round trip) after its datagram is lost; a transform at
  rest that is lost converges only by refresh.
- `Session` requires both ends to set `fields` the same way; `StateKey` now also requires `Sync`.
- The SceneDB tests are behind the crate feature `scenedb` (an optional dependency; the library never depends on SceneDB) and need the implementation libraries next to the test executable: `cargo test --release -p pulsar_state_sync -p scenedb_impl -p profiling_impl --features pulsar_state_sync/scenedb,scenedb_impl/gpu --test scenedb_shared`. They were run in the pool slot `D:/cargo-target/pulsar-2`, because changing the package selection in the shared `D:/cargo-target/pulsar` directory rewrites the hash-less shared libraries (`scenedb_api.dll`, `reflection_dylib.dll`, ...) that other builds there load (see `.agents/BUILD_LESSONS.md`). The 24 other tests do not load SceneDB and run with plain `cargo test --release -p pulsar_state_sync`.

## 18. Open items closed (2026-12-17)

### 18.1 Sibling order is a replicated, undoable op

Not a field of the node (the objects' `SiblingIndex` values come from a process-wide counter and mean nothing on another machine), but a relative op: `Edit::MoveSibling { id, after }` (wire tag 8): place `id` right after its sibling `after`, first when `None`. A create or a change of parent still appends last, so replicas that apply the same ops in the authority's order agree without sharing ordinals; a move after a sibling that has just gone is refused and rolled back like any edit of a missing field.

- `SceneBackend` gained `siblings(id)`, `place(id, after)` and `order_hash()` (the digest covers every parent's child order, so a divergence is repaired by the resync). `MemScene` keeps a sequence per object; `LiveScene` places by adjacent `reorder_sibling` swaps (no ordinal is invented).
- A local capture carries `sibling_after` (the id of the sibling before, `null` when first): a derived key that is never stored or replicated (`path::protected`, stripped on every write). `diff::node_edits` turns a change of it into `MoveSibling`, `diff::order_moves` orders a set of moves so each follows the move it depends on. `capture_ids` adds it for captures of up to 64 objects (one sibling scan per parent); a bigger capture (a subtree delete) does not.
- Undo is exact: `Step::Placed` records the place left, a removed subtree records each object's predecessor (`Gone`), a reparent records the place it leaves, and a revert puts them back. Found by the soak: before this, a revert re-appended and replicas diverged in order.
- Editor: `SceneCommand::SwapSiblings { id, other }` (one undo step; used by Alt+Up/Down in the Hierarchy panel, the Hierarchy alt-drop and `level_editor_reorder_object`). Unrecorded moves (a tool that calls `move_object_up`) are found by the watcher through a `SiblingIndex` cursor and shared as `MoveSibling`.
- Known: outside a session the swap leaves a local undo checkpoint that does not restore the order (the snapshot history does not store sibling order; it did not before either, the old calls left no step at all). In a session undo is exact.

### 18.2 Guest edits that bypass `execute_command`

The net thread's watcher already runs on both sides and shares a guest's unrecorded edit (`submit_detected`; test `a_guests_direct_edit_reaches_the_host_and_adds_no_undo_step`). What could still lose it was a host digest arriving inside the 120 ms the watcher lets an edit settle: the guest resynced to the host's world. The guest now reads the journals when a digest arrives and ignores it while an edit of its own waits to be shared (`a_guests_direct_edit_is_not_overwritten_by_a_digest_that_arrives_first`). A write that bypasses the change journals altogether (a plugin writing raw memory) is still invisible.

### 18.3 Plugin component data (a sculpt stroke)

A plugin's `Extension` command is recorded like any command (its scope names the objects). Its undo step recorded by the plugin (`commit_extension_edit`) and its writes to a registered component class are found by the class journal. What travels:

- a changed instance is diffed against the last value shared (`watch::DataCache`: per object and instance, 16 MiB total, dropped for an object when a remote write or a recorded edit touches it, never older than the world): a long array (over 32 elements) that changed in at most 64 places is sent as those elements (`.../h/500`); more than that, as one value. Without a baseline: one edit per top-level key.
- Bound: an op holds 256 edits and a value may be 256 KiB (`MAX_JSON_LEN`). A change over either is not shared by the log (`diff::unsendable`); the editor says so (`Pump::error`, "an edit was too large to share") instead of dropping it silently. The host's digest repairs the others after a host edit; a guest's oversize edit stays local. A true big-data path (chunked or a binary lane for a heightmap) is not built: it needs a plugin-owned, versioned format, which is the plugin's to define.

### 18.4 `LiveScene::read` cost (item 19)

Test `live_scene_read_and_write_cost_under_a_25_hz_drag` (release, a 2,000-object scene, one object with N `LightComponent`s, mean of 200 calls; "write" is `write_node` of an unchanged node, which is what a remote transform edit costs after its read):

| components | read | write (unchanged) | one drag tick (read + write) at 25 Hz |
|---:|---:|---:|---:|
| 1 | 13 us | 39 us | 0.13 % of a core |
| 16 | 188 us | 295 us | 1.2 % |
| 64 | 1.23 ms | 1.70 ms | 7.3 % |
| 256 | 6.14 ms | 7.70 ms | 34.6 % |

It is linear in the component count (about 24 us per component to read, 30 us to compare and write): every op re-encodes every component of the object it touches. Fine for the objects a level has (a handful of components: about 1 % of a core); it matters from about 64 components (7 %), and at 256 it is a third of a core on each editor, the authority included. Not fixed here, on purpose: the obvious shortcut (a transform-only op reads and writes a node without components, `ApplyScope::transform_only`) is unsafe, because the adapter keeps the node it read as the undo (`Step::Replaced`) and as the base of `inverse`, so a component-less node would delete the components on a revert. The right fix is a per-instance dirty check: remember the encoded record of each instance with the world revision of its class journal and re-encode only instances whose journal moved (the watcher already holds those cursors); it needs the cache to be invalidated by a remote write the way `DataCache` is. Measured, not built. The sibling scan a capture adds (`children_of`, one per parent) was not timed at scale.

### 18.5 Remote selection outline (item 18)

Done in the renderer (see "What other people look like in the editor"); the row in the table was stale. No Helio change in this pass. The acceptance test `what_another_participant_selected_is_outlined_in_their_color_and_ours_stays_yellow` needs a GPU and was not run here.

### 18.6 SceneDB shared access: what the collab path uses, and what must move first

SceneDB's `SharedWorld`/`SharedView` (`scenedb_api/src/shared.rs`, `docs/SHARED_ACCESS.md`) lets threads write plain-data components (`SharedPlain`: Transform-like) through a striped seqlock while a holder of `&mut World` excludes them. The editor owns the world as `Arc<RwLock<SceneDb>>` and readers take the **read** lock and read rows plainly (`get`, queries). A shared write under a read lock would race those plain reads. So nothing here writes through shared access yet, and the ownership is unchanged.

Done now (safe under the current lock): the watcher's cursors on `Transform`, `Name`, `Visibility`, `RenderProps`, `Parent`, `SiblingIndex` are **coalesced** (`open_change_cursor_coalesced`: one record per entity per read, a dirty bit per shared write); the watcher only asks "did it change". Class cursors stay plain (there is no coalesced open by component id). Ids and component meta stay exact.

Design for the remote writes (interpolated poses, `interpolate()`, and the transform `Set` of `write_node`): batch them with `write_many` on `SharedGuard` and use `slot()` for an object that is written every step; one gate entry per 64 writes. The writer needs `Transform` to be `SharedPlain` (a plain `[f64;3]+[f32;3]+[f32;3]` row; check the size/alignment words path) and no handle ledger.

Readers that must move to shared reads (or to `exclusive()`) **before** any writer uses shared writes, because they read rows with the plain API under the read lock:

| Reader | Where | Move to |
|---|---|---|
| Renderer scene sync and GPU row publishing | `engine_backend/src/subsystems/render/helio_renderer/scene_renderer.rs` (`scene.read()` at the frame's reads), `scene/helio_bridge.rs` (`scene.read().world`), `host_parts.rs`, `services/gpu_renderer.rs` | `SharedWorld::exclusive()` for the frame's flush (it already needs `&mut World` for the mirror) and `shared().read` for single rows |
| Construct pump, level instances, texture resize, runtime level, PIE host | `scene/construct_pump.rs`, `scene/runtime_level.rs`, `scene/texture_resize.rs`, `services/pie_host.rs` | `exclusive()` (structural work) |
| Scene directory and inspector | `services/scene_directory.rs`, `ui_scene_inspector` | `shared().read::<T>` for fields, `exclusive()` for queries |
| Level editor: hierarchy projection, properties, viewport picking, gizmo, status | `ui_level_editor` (`get_hierarchy_projection`, `get_all_objects`, `world.get::<Transform>` in the viewport/tools) | `exclusive()` guard or `shared().read` |
| The collab net thread itself | `core/collab/core.rs` (`interpolate`, `marks`, `send_poses` read `Transform`), `watch.rs` | `shared().read` for poses; `marks` and `LiveScene::read` stay exclusive (they query) |

The swap of `Arc<RwLock<SceneDb>>` for a `SharedWorld` is the owner's change; this list is its order of work. Until then writers keep the write lock and the `try_write_for(2 ms)` skips.

The list above is not complete: plugins read `Transform` plainly too (`physics_plugin`, `physics2d`, `character`, `voxel`, `splines`, `lights`, `skm_editor`), and so do queries and reflected reads. All of them must move before `Transform` can be `SharedPlain`.

### 18.7 Shorter write holds (2026-12-18, writes still exclusive)

- A remote node write is compared under the read lock (`scene_edit::collab::plan_node`) and only the differences are written (`write_planned`). If the world's revision moved in between, it is compared again under the write lock. A move writes the `Transform` alone (it used to insert `Name`, `Visibility` and `RenderProps` too, which woke their watchers).
- Remote selection marks are worked out under the read lock; the write lock is taken only when a mark changes.
- The renderer takes the write lock for camera ground, lift and clip planes only when some content reports ground (`GroundQueries::reports`); before, a perspective frame took it every time.

Not measured. The 18.4 costs of a changed component are unchanged.
