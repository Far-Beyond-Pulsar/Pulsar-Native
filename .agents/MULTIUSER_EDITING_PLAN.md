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

**Decided on the way (flag to the user):** (1) scene objects are addressed by their stable string id, not entity bits (section 15); (2) the host's authority doc is the host's own world (no twin copy), its own edits go through `submit_local_applied`; (3) TCP only, no encryption, a join token; run it inside a VPN or trusted network.

### Known gaps and open items (engine phase)

| # | Item | Impact |
|---|---|---|
| 15 | Edits that bypass `execute_command` are not recorded. Closed: the placement drop (`finish_active_placement`) records itself, and the host broadcasts a digest within a second of a world change no recorded edit or remote op explains (`LevelCollab::note_revision`), so a guest that differs resyncs. Still open: such an edit made on a *guest* is overwritten at the next host digest instead of being shared; sibling order (`move_object_up/down`, `swap`) is not a replicated field; plugin `Extension` data edits (a sculpt stroke) go through the digest net, not the log. | residual |
| 16 | Closed: opening another level leaves the session (`set_current_scene` with a new history calls `stop_collab`, logged); Play is refused while a session is open (`begin_pie` shows a notification). | done |
| 17 | Closed: one Collaboration window (`ui_multiplayer`) starts, joins and ends everything (see "One window" below). The old `ui::replication` bridge is still wired in that window, because the hosted Studio session delivers its `StatePatch` through it; the pulsar-relay never carried `ReplicationUpdate` (its protocol has no such message), so over the relay that bridge was inert. Retiring it needs the Studio server's side decided. | Studio decision |
| 18 | Remote selection is drawn in the hierarchy (a colored dot per participant) and in the viewport (`ui/viewport/remote_selection.rs`: a colored name tag at each object's world position, projected by `HelioRenderer::project_world_point`; the controls signature carries the pixel positions so the panel repaints when the camera moves). The tag marks the object's origin, not an outline of its shape. Not yet seen in a running editor. | outline of the shape open |
| 19 | `LiveScene::read` encodes an object's components every call (each op reads once). Measured nothing yet; a large component list under a 25 Hz drag may cost. A per-component dirty check is the fix if it shows. | perf, unmeasured |
| 20 | `set_id_namespace` is process-wide per `pulsar_scene_model` copy: a plugin DLL with its own copy mints un-namespaced ids (`Exists` reject rolls the edit back, never corrupts). | linked mode is fine |
| 21 | No transport encryption or per-user accounts; the token is shared. | before use outside a trusted network |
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
- **Direct (LAN).** Without a relay session, the connection form has a "Direct connection (LAN)" card: host the open level on the port in the server field, or join an address:port, with the password field as the token. Unencrypted: a trusted network or VPN.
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
- **Open:** the camera is a flat marker, not a lit 3D camera model; only the
  Name field shows carets; the scene-inventory architecture gate had three
  failures not from this work (world_ext / new_state statics, two renderer
  `World::query` calls) when this was written.
