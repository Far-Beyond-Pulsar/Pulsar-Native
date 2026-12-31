//! What a plugin says about a file type of its own, so that an assistant can
//! read, check and write its files.
//!
//! A plugin adds one [`AssetFormat`] for each file type from its root's `build`.
//! The editor's MCP server (`ui_mcp`) has one set of tools for all of them:
//! they find the project's file, keep the call inside the project, call the
//! functions here and do the writing. A plugin adds no tool, touches no disk
//! and waits for no thread.
//!
//! ```rust,ignore
//! p.add(AssetFormat {
//!     origin: p.origin(),
//!     extension: "recipe",
//!     title: "Recipe",
//!     summary: "What a workbench makes, and from what.",
//!     describe: recipe_tools::describe,
//!     check: recipe_tools::check,
//!     editor: Some(AssetEditor::of::<RecipeDocument>()),
//! });
//! ```
//!
//! Text crosses the plugin library boundary, never a `serde_json::Value`: two
//! libraries can be built with different features of `serde_json`.

use std::path::{Path, PathBuf};

use gpui::{App, Context, Entity, Global, WeakEntity};

use crate::undo::DocumentId;

/// A file type whose files an assistant can read, check and write.
///
/// The files are JSON text.
pub struct AssetFormat {
    /// The plugin's root ([`pulsar_plugins::PluginBuilder::origin`]).
    pub origin: &'static str,
    /// The end of its files' names, without the first dot (`"recipe"`,
    /// `"recipe.json"`). The longest one that fits a file is its format.
    pub extension: &'static str,
    /// What a person calls such a file, in English (`"Recipe"`).
    pub title: &'static str,
    /// One sentence that says what the file is for: what a caller picks a
    /// format from.
    pub summary: &'static str,
    /// How a file is laid out, as the text of a JSON object, for a reader that
    /// has never seen one: `"file"`, its fields with their units, ranges,
    /// choices and defaults; `"example"`, a small whole file that passes
    /// [`check`](Self::check); and whatever else helps, such as the names a
    /// field can hold. Make it from the code's own tables where there are any,
    /// so that it cannot fall behind them.
    pub describe: fn() -> String,
    /// Read `text` as the file `at`, and say what is wrong with it. `Err` when
    /// it is no such file at all, with the reason and where in the text it is.
    ///
    /// Runs on a worker thread. It may read other files of the project and
    /// writes none. `at` need not hold `text`, which can be a proposal.
    pub check: fn(at: &AssetFile, text: &str) -> Result<CheckedAsset, String>,
    /// The editor that can have such a file open. `None` when there is none:
    /// its files are then always written on disk.
    pub editor: Option<AssetEditor>,
}

/// The file a call is about. It is inside the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetFile {
    /// The folder of the open project.
    pub project: PathBuf,
    /// The file's full path.
    pub path: PathBuf,
    /// Its path from the project's folder, with `/`: how other files name it.
    pub relative: String,
}

/// What [`AssetFormat::check`] made of a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedAsset {
    /// The file as this build saves it: what is written. A field that this
    /// build does not know must still be in it, or the text must have been
    /// refused; the tools do not write a file that lost one. The same holds for
    /// an item of a list: the tools refuse a text in which a list is shorter
    /// than it was given, also when the items were merged on purpose. Report
    /// such items as a problem instead, and let the caller take them out. Only a
    /// list that is made from other parts of the file may get shorter with those:
    /// the tools let it when the caller left the list alone and a check of the
    /// file as it was keeps all of it. The tools also check this text itself, and
    /// write only one that works.
    pub text: String,
    /// What is wrong, worst first.
    pub problems: Vec<AssetProblem>,
}

impl CheckedAsset {
    /// Whether the file may be written: nothing in it is an
    /// [`Error`](ProblemLevel::Error).
    pub fn works(&self) -> bool {
        !self
            .problems
            .iter()
            .any(|problem| problem.level == ProblemLevel::Error)
    }
}

/// One thing that is wrong with a file, or worth knowing about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetProblem {
    pub level: ProblemLevel,
    /// What it is about, so that the caller finds it in the file: an id or a
    /// name in it, or a JSON pointer (`/steps/2`). Empty for the whole file.
    pub at: String,
    /// What is wrong and, where it is not plain, what to do about it.
    pub message: String,
}

/// How bad an [`AssetProblem`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProblemLevel {
    /// The file would not work. It is not written.
    Error,
    /// Legal, and probably not what was meant. It is written.
    Warning,
    /// Nothing is wrong.
    Note,
}

/// How the tools reach the editor of an [`AssetFormat`]. Make one with
/// [`AssetEditor::of`]. Both functions run on the UI thread.
#[derive(Clone, Copy)]
pub struct AssetEditor {
    /// The open file at this path; `None` when no editor has it.
    pub look: fn(&Path, &App) -> Option<OpenAssetState>,
    /// [`EditsAsset::replace_asset`] of the open file at this path.
    pub replace: fn(&Path, &str, &mut App) -> Result<(), String>,
}

impl AssetEditor {
    /// The editor whose open files are `E`s, each announced with
    /// [`track_asset`].
    pub const fn of<E: EditsAsset>() -> Self {
        Self {
            look: look::<E>,
            replace: replace::<E>,
        }
    }
}

/// An open file as its editor has it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenAssetState {
    /// The file is still being read.
    Reading,
    /// The editor could not read the file, for this reason, and does not write
    /// over it.
    Unreadable(String),
    Ready {
        /// What it holds, as it would save it.
        text: String,
        /// Whether the file on disk has all of it.
        saved: bool,
        /// Why the last save failed, until the next one.
        save_failed: Option<String>,
    },
}

/// What holds one open file of a format: an editor's document, or the editor
/// itself when its document is no entity of its own.
pub trait EditsAsset: Sized + 'static {
    /// The file it holds; `None` for one that was never saved.
    fn asset_path(&self) -> Option<&Path>;

    /// The file as it is now.
    fn asset_state(&self, cx: &App) -> OpenAssetState;

    /// Hold `text` instead, as one step of the undo history, and start saving
    /// it, as the editor's own Save does. `Err` when nothing was changed.
    ///
    /// It is asked only while the file is ready and saved, and `text` is what
    /// [`AssetFormat::check`] returned. It does not wait for the disk: the
    /// tools look at [`asset_state`](Self::asset_state) until it is saved or the
    /// save has failed.
    fn replace_asset(&mut self, text: &str, cx: &mut Context<Self>) -> Result<(), String>;
}

/// The `E`s that were made, for the tools to find the one of a file.
struct Tracked<E>(Vec<WeakEntity<E>>);

impl<E> Default for Tracked<E> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<E: 'static> Global for Tracked<E> {}

/// Let the tools find this open file. Call it once, where the document is made;
/// one that is closed is forgotten.
pub fn track_asset<E: EditsAsset>(cx: &mut Context<E>) {
    let entity = cx.weak_entity();
    let tracked = cx.default_global::<Tracked<E>>();
    tracked.0.retain(|other| other.upgrade().is_some());
    tracked.0.push(entity);
}

/// The open `E` that holds the file at `path`, the first when there are two.
fn find<E: EditsAsset>(path: &Path, cx: &App) -> Option<Entity<E>> {
    let wanted = DocumentId::for_path(path);
    let mut open = cx
        .try_global::<Tracked<E>>()?
        .0
        .iter()
        .filter_map(WeakEntity::upgrade);
    open.find(|open| {
        let held = open.read(cx).asset_path();
        held.is_some_and(|held| DocumentId::for_path(held) == wanted)
    })
}

fn look<E: EditsAsset>(path: &Path, cx: &App) -> Option<OpenAssetState> {
    let open = find::<E>(path, cx)?;
    Some(open.read(cx).asset_state(cx))
}

fn replace<E: EditsAsset>(path: &Path, text: &str, cx: &mut App) -> Result<(), String> {
    let open = find::<E>(path, cx).ok_or("its editor was closed")?;
    open.update(cx, |open, cx| open.replace_asset(text, cx))
}

/// The files that are always saved together with one of an [`AssetFormat`], such
/// as a picture made from it. For a format that has some; most have none.
///
/// The tools write them when they write a file that is not open. An open one is
/// saved by its editor, which writes them itself.
pub struct AssetCompanions {
    /// The plugin's root, the same as the format's.
    pub origin: &'static str,
    /// The format's [`extension`](AssetFormat::extension).
    pub extension: &'static str,
    /// The files that go with `text`, which is what [`AssetFormat::check`]
    /// returned and what `at` is about to hold. `Err` when they cannot be made:
    /// nothing is written then.
    ///
    /// Runs on a worker thread and writes nothing.
    pub files: fn(at: &AssetFile, text: &str) -> Result<Vec<CompanionFile>, String>,
}

/// One file of [`AssetCompanions`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompanionFile {
    /// Its name, in the folder of the asset file (`"tea.card.png"`). No path.
    pub name: String,
    pub contents: Vec<u8>,
}

impl pulsar_plugins::Contribution for AssetCompanions {
    const CATEGORY: &'static str = "editor.asset_companions";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.extension.to_owned()
    }

    fn label(&self) -> String {
        format!("Files beside .{}", self.extension)
    }
}

pulsar_plugins::registration!(AssetCompanions);

impl pulsar_plugins::Contribution for AssetFormat {
    const CATEGORY: &'static str = "editor.asset_format";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.extension.to_owned()
    }

    fn label(&self) -> String {
        self.title.to_owned()
    }
}

pulsar_plugins::registration!(AssetFormat);
