//! Every folder the engine generates data in, and what bounds each one.

use std::time::Duration;

use super::Budget;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// What bounds a folder.
#[derive(Clone, Copy, Debug)]
pub enum Policy {
    /// Regenerable or disposable: the sweep deletes the oldest past the budget.
    Capped(Budget),
    /// The code that writes it enforces the limit named here.
    LimitedByOwner(&'static str),
    /// Its owner removes what is superseded, as `by` says. What is left is in
    /// use or may be wanted back, so the sweep only warns above `warn_bytes`.
    PrunedByOwner { by: &'static str, warn_bytes: u64 },
    /// Something the user made or may want back. Never deleted by the engine;
    /// it warns above `warn_bytes`.
    UserData { warn_bytes: u64 },
    /// Cannot grow with use, for the reason given: settings and records
    /// rewritten in place.
    DoesNotAccumulate(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct Location {
    /// The first path component below the root.
    pub path: &'static str,
    pub policy: Policy,
}

const fn at(path: &'static str, policy: Policy) -> Location {
    Location { path, policy }
}

const fn capped(
    max_bytes: u64,
    max_entries: usize,
    keep_newest: usize,
    min_idle: Duration,
) -> Policy {
    Policy::Capped(Budget {
        max_bytes,
        max_entries,
        keep_newest,
        min_idle,
    })
}

const fn settings(path: &'static str) -> Location {
    at(
        path,
        Policy::DoesNotAccumulate("settings, rewritten in place"),
    )
}

const fn record(path: &'static str) -> Location {
    at(
        path,
        Policy::DoesNotAccumulate("one record per project item, rewritten in place"),
    )
}

/// The project locations the engine makes again when they are gone, with what
/// each holds. Only these can be cleared by hand ([`super::clear`]), and the
/// capped ones among them take a limit of the user's choosing
/// ([`super::set_limit`]). Never add a folder that holds something the user
/// made, a save, a backup or a record of what happened.
pub const PROJECT_REBUILDABLE: &[(&str, &str)] = &[
    (
        "cache",
        "Derived data, pipeline and sync caches and previews, made again from the project. The \
         file index is kept. The derived data limit is set under Streaming.",
    ),
    (
        "cache/level_heads",
        "Headers of split levels, read from the levels again.",
    ),
    (
        "cache/derived/squares",
        "What stands for far places of streaming levels, made again when a game is packaged.",
    ),
    ("thumbnails", "Pictures of assets, drawn again when shown."),
    (
        "tab_previews",
        "Pictures of editor tabs, taken again when needed.",
    ),
    (
        "publish",
        "Upload scripts, logs and chunk caches, made again by the next publish.",
    ),
];

/// Like [`PROJECT_REBUILDABLE`], below the per-user app data folder.
pub const USER_REBUILDABLE: &[(&str, &str)] = &[
    (
        "plugin_compat",
        "Rewritten copies of plugin libraries, made again when a plugin loads.",
    ),
    (
        "packages",
        "Repositories packages were fetched from. Fetched again when needed.",
    ),
    (
        "package_review",
        "Temporary copies made to check what a package compiles.",
    ),
    (
        "project_plugins",
        "Built libraries of projects' own plugins, rebuilt when a project opens.",
    ),
];

/// Below `<project>/.pulsar/`.
pub const PROJECT_LOCATIONS: &[Location] = &[
    at(
        "cache",
        Policy::LimitedByOwner(
            "files.db: its write-ahead log is capped (`journal_size_limit`); derived/: \
             streaming.derived_cache_mb, pruned when the project opens, but for squares/ (below); impostor/: trimmed by the meshes' \
             impostor store after a bake; clade/: trimmed by the meshes' clade store after a cook; clade_preview/: trimmed by the \
             Clade editor when it opens a view; sync/: the sync hash cache (rewritten in place) and partial \
             transfers (removed when unused for a week); pipeline_cache.<api>.bin: Helio's driver \
             cache, one file a graphics API, rewritten in place and at most 384 MiB; stale *.tmp \
             files: the sweep; level_cells/: the far cells of a streaming level while it plays, one file \
             a load, deleted as soon as it is open",
        ),
    ),
    // What the files of split levels start with, one file a level: made again
    // when it is not there.
    at("cache/level_heads", capped(256 * MIB, 64, 1, HOUR)),
    // The far squares of streaming levels (`level_streaming::squares::bake`), a
    // folder each. A bake and a game played in the project write to those they
    // use, so the unused ones go first.
    at(
        "cache/derived/squares",
        capped(8 * GIB, 100_000, 0, DAY),
    ),
    at(
        "sync",
        Policy::LimitedByOwner(
            "engine_fs::sync: one state file per project joined, rewritten in place; merge bases \
             trimmed to 512 MiB after each sync",
        ),
    ),
    at(
        "packages",
        Policy::LimitedByOwner(
            "package_manager: the files of the packages Pulsar.lock names, at most 4 GiB each and \
             16 GiB together; a folder nothing locks and no editor holds is removed after a change",
        ),
    ),
    // What a session sync replaced or deleted. `trash` as a whole is the user's.
    at("trash/sync", Policy::Capped(crate::sync::TRASH_BUDGET)),
    // The originals of render graphs converted to a newer format on load.
    at("trash/rendergraph-v1", capped(32 * MIB, 256, 0, HOUR)),
    at("thumbnails", capped(256 * MIB, 20_000, 0, HOUR)),
    at("crash-reports", capped(64 * MIB, 50, 5, HOUR)),
    at("tab_previews", capped(64 * MIB, 1_000, 0, HOUR)),
    // Nothing starts the memory tracker's database today; it only adds rows.
    at("memory", capped(256 * MIB, 10, 0, HOUR)),
    // The editor's recorded builds (`ui_nebula::library`), one file for each
    // session.
    at("nebula", capped(GIB, 64, 3, HOUR)),
    at(
        "profiling",
        Policy::UserData {
            warn_bytes: 2 * GIB,
        },
    ),
    at(
        "screenshots",
        Policy::UserData {
            warn_bytes: 512 * MIB,
        },
    ),
    at(
        "ai_scratch",
        Policy::UserData {
            warn_bytes: 256 * MIB,
        },
    ),
    at(
        "ai_memories",
        Policy::UserData {
            warn_bytes: 64 * MIB,
        },
    ),
    at(
        "chats",
        Policy::UserData {
            warn_bytes: 256 * MIB,
        },
    ),
    // Autosaved copies of unsaved levels (`ui_level_editor::recovery`).
    at(
        "recovery",
        Policy::LimitedByOwner(
            "the level editor: two generations of one copy a level and one set aside, rewritten in \
             place; a save or a discard deletes a level's copy",
        ),
    ),
    // The player's graphics options from games played from the project: one
    // small file, replaced on each save.
    at(
        "player_graphics.json",
        Policy::UserData {
            warn_bytes: MIB,
        },
    ),
    // The keys the player chose in games played from the project: one small
    // file, replaced on each change.
    at(
        "player_keys.json",
        Policy::UserData {
            warn_bytes: MIB,
        },
    ),
    // Games saved while playing in the editor or running from the project.
    at(
        "saves",
        Policy::UserData {
            warn_bytes: 512 * MIB,
        },
    ),
    // What games played from the project write with the File I/O nodes
    // (`pulsar_std`'s `file_io`).
    at(
        "files",
        Policy::UserData {
            warn_bytes: 512 * MIB,
        },
    ),
    // Project prompt templates are authored data, like the saved chats.
    at(
        "commands",
        Policy::UserData {
            warn_bytes: 16 * MIB,
        },
    ),
    at("models", Policy::UserData { warn_bytes: GIB }),
    at(
        "thumbnail.png",
        Policy::DoesNotAccumulate("one picture of the project, overwritten on save"),
    ),
    at(
        "mcp-call",
        Policy::DoesNotAccumulate("a path the MCP bridge checks; no file is made there"),
    ),
    at("trash", Policy::UserData { warn_bytes: GIB }),
    // A publisher's upload scripts, logs and chunk cache, a folder each: all
    // made again by the next publish.
    at("publish", capped(4 * GIB, 16, 1, DAY)),
    at(
        "plugins",
        Policy::UserData {
            warn_bytes: 2 * GIB,
        },
    ),
    at(
        "sdk",
        Policy::DoesNotAccumulate("a mirror of the engine SDK; a sync removes anything else"),
    ),
    at(
        "build",
        Policy::DoesNotAccumulate(
            "the generated crates and class folders, rewritten by each generation and run, and the \
             hashes of the assets the last cook copied, rewritten by each cook",
        ),
    ),
    // Copies of the project made before another engine opened it. The newest
    // stays whatever its size.
    at("backups", capped(20 * GIB, 3, 1, DAY)),
    settings("engine.toml"),
    settings("project"),
    settings("plugin"),
    settings("build_configurations.toml"),
    settings("multiplayer_settings.toml"),
    settings("keybindings.json"),
    // Nine camera views per level, at most 64 levels (`ui_level_editor::state::camera_bookmarks`).
    settings("camera_bookmarks.json"),
    // Per-tool agent chat approval rules (`agent_chat_tools::policy`): allow/deny lists rewritten in place on each "always allow".
    settings("agent_permissions.json"),
    // Per-texture quality overrides (`helio_component::texture_groups`): rules and entries a person or the Memory Explorer writes, one entry per texture; larger than `streaming.texture_overrides_max_kb` (default 1 MiB) is ignored.
    settings("texture_groups.json"),
    at(
        "editor.lock",
        Policy::DoesNotAccumulate(
            "an empty file that an editor process locks while it has the project open",
        ),
    ),
    settings("layout.json"),
    settings("layout.json.bak"),
    settings("flamegraph_layout.json"),
    settings("content.key"),
    record("asset_ids.json"),
    record("import_db.json"),
    record("import_options.json"),
    // Import presets a person names, and one last-used and one automatic set per format.
    settings("import_presets.json"),
    record("trait_index.json"),
    record("dismissed_findings.txt"),
];

/// Below the per-user app data folder.
pub const USER_LOCATIONS: &[Location] = &[
    // One folder per run; each run's log is a `CappedLog`.
    at("logs", capped(256 * MIB, 30, 5, HOUR)),
    // Reports of runs that crashed, one folder each (`crash_reports`).
    at("crash-reports", capped(256 * MIB, 20, 3, HOUR)),
    // One marker per running editor, and the dump of one that crashed; the
    // next start turns those into a report.
    at("sessions", capped(256 * MIB, 64, 16, DAY)),
    // The MCP servers' endpoint files, one per editor process with MCP on,
    // removed when its server stops; a killed process leaves its file.
    at("mcp", capped(MIB, 32, 8, DAY)),
    // Rewritten copies of plugin libraries, one folder per engine build.
    at("plugin_compat", capped(512 * MIB, 8, 3, DAY)),
    // Repositories packages were fetched from, one each: fetched again when needed.
    at("packages", capped(8 * GIB, 512, 0, DAY)),
    // One small file per package folder of a project that this machine
    // verified; a lost one means restoring that project again.
    at("package_records", capped(16 * MIB, 4096, 0, DAY)),
    // Copies of a game's crates that `cargo metadata` resolves to check what
    // packages' plugins compile, one folder per process, removed when done.
    at("package_review", capped(256 * MIB, 16, 0, DAY)),
    // Libraries of projects' own plugins, one folder per project, rebuilt when it opens.
    at("project_plugins", capped(2 * GIB, 16, 2, DAY)),
    settings("configs"),
    // The size limits the user chose on the Disk Usage page (`super::limits`).
    settings("disk_limits.json"),
    settings(".themes_cache.json"),
    settings("themes.lock.json"),
    // Which projects' own plugins the user allowed (`pulsar_project::local_plugins`).
    settings("project_plugin_trust.json"),
    // What the user allowed of the packages' native code, at most 512 entries
    // (`pulsar_project::package_plugins`).
    settings("package_code_trust.json"),
    at(
        "themes",
        Policy::DoesNotAccumulate("themes the user installs, one folder or file each"),
    ),
    at(
        "registries",
        Policy::DoesNotAccumulate("one copy of each configured registry, replaced on refresh"),
    ),
    at(
        "tools",
        Policy::DoesNotAccumulate("downloaded language servers, one install of each"),
    ),
    // Vendors' files the person accepted a license for.
    at(
        "external",
        Policy::PrunedByOwner {
            by: "pulsar_project::external::prune_superseded: versions no plugin here asks for any \
                 more, 30 days after they were last asked for",
            warn_bytes: 4 * GIB,
        },
    ),
    at(
        "bin",
        Policy::DoesNotAccumulate("the dialog helper, replaced in place"),
    ),
    at(
        "mcp",
        Policy::LimitedByOwner(
            "pulsar_mcp: one endpoint file per running editor with MCP on, removed when its server stops, \
             or when the next one starts if the editor crashed",
        ),
    ),
];
