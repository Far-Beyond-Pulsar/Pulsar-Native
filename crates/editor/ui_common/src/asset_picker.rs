use crate::in_task::InTask as _;
use crate::tokens;
use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{prelude::*, *};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use ui::button::{Button, ButtonVariants as _};
use ui::dropdown::{AssetSearchableList, AssetSearchableListEvent};
use ui::{h_flex, popover::Popover, ActiveTheme as _, Icon, IconName, Sizable as _};

#[derive(Debug, Clone, Copy)]
pub struct AssetPickedEvent;

#[derive(Clone, PartialEq)]
struct AssetItem {
    /// Filename component shown as the primary title (e.g. "SM_Cube.fbx").
    display_name: String,
    /// Full relative asset path, or no path for the Create command.
    path: Option<String>,
}

impl AssetItem {
    fn create() -> Self {
        Self {
            display_name: "Create".into(),
            path: None,
        }
    }

    fn of(path: String) -> Self {
        Self {
            display_name: Path::new(&path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone()),
            path: Some(path),
        }
    }
}

#[derive(Clone, Debug)]
pub enum AssetQuery {
    Extension(String),
    FileType(String),
    /// Folder-backed assets identified by a marker file inside the folder.
    FolderMarker(String),
}

impl AssetQuery {
    pub fn extension(ext: impl Into<String>) -> Self {
        Self::Extension(ext.into())
    }

    pub fn file_type(id: impl Into<String>) -> Self {
        Self::FileType(id.into())
    }

    pub fn folder_marker(marker_file: impl Into<String>) -> Self {
        Self::FolderMarker(marker_file.into())
    }

    /// Queries for every extension supported by a typed asset-reference kind.
    pub fn for_kind<K: pulsar_reflection::AssetKind>() -> Vec<Self> {
        K::EXTENSIONS
            .iter()
            .map(|extension| Self::extension(*extension))
            .collect()
    }

    /// Common raster and GPU texture formats offered by the texture picker.
    pub fn texture_images() -> Vec<Self> {
        // What `helio_textures::image_files` reads, and so also what the
        // importers bring in.
        [
            "png", "jpg", "jpeg", "webp", "tga", "bmp", "gif", "tif", "tiff", "dds",
        ]
        .into_iter()
        .map(Self::extension)
        .collect()
    }
}

pub struct AssetPicker {
    searchable_list: Entity<AssetSearchableList<AssetItem>>,
    create_action: Option<AssetCreateAction>,
    /// Loaded thumbnails by path. Shared with the list, which reads it per visible row.
    thumbnails:
        std::rc::Rc<std::cell::RefCell<std::collections::HashMap<String, Arc<gpui::RenderImage>>>>,
    /// What the list offers.
    items: Vec<AssetItem>,
    /// The engine's own assets, offered beside the project's.
    builtins: BTreeSet<String>,
    /// Which of the project's files are offered.
    queries: Vec<AssetQuery>,
    /// [`engine_fs::events::generation`] when the project's files were last
    /// listed, and whether a listing is under way.
    listed: u64,
    listing: bool,
    /// The file each thumbnail request resolved to; `None` while it is looked
    /// for, and for a path that names no file.
    thumbnail_requested: std::collections::HashMap<String, Option<PathBuf>>,
    /// Project root — used to resolve relative project asset paths.
    project_root: Option<PathBuf>,
    /// Engine assets root — used to resolve relative builtin paths (e.g. "meshes/primitives/SM_Cube.fbx").
    engine_assets_root: PathBuf,
    /// Root passed to engine_fs thumbnail cache. For project assets this is the
    /// project root; for engine builtins it falls back to cwd (alongside `assets/`).
    thumbnail_cache_root: PathBuf,
    selected_path: String,
    _subscriptions: Vec<Subscription>,
}

type AssetCreateAction = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

impl EventEmitter<DismissEvent> for AssetPicker {}
impl EventEmitter<AssetPickedEvent> for AssetPicker {}

impl Focusable for AssetPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.searchable_list.read(cx).focus_handle(cx)
    }
}

#[derive(IntoElement)]
struct AssetPickerControl {
    picker: Entity<AssetPicker>,
    id: ElementId,
    anchor: Corner,
    trigger: Button,
    label: SharedString,
}

impl RenderOnce for AssetPickerControl {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            picker,
            id,
            anchor,
            trigger,
            label,
        } = self;
        let state = picker.read(cx);
        let selected = !state.selected_path.is_empty();
        let thumbnail = state.thumbnail_for_path(&state.selected_path);
        if selected && !state.thumbnail_requested.contains_key(&state.selected_path) {
            let path = state.selected_path.clone();
            picker.update(cx, |picker, cx| picker.ensure_thumbnail(path, cx));
        }
        let state = picker.read(cx);
        let can_reveal = state
            .thumbnail_requested
            .get(&state.selected_path)
            .is_some_and(Option::is_some);
        let mut columns = Vec::with_capacity(3);
        if selected {
            columns.push(GridTrackSize::Length(px(16.).into()));
        }
        columns.extend([
            GridTrackSize::Fraction(1.),
            GridTrackSize::Length(px(12.).into()),
        ]);
        let mut content_row = div()
            .grid()
            .w_full()
            .min_w_0()
            .grid_template_columns(columns)
            .items_center()
            .gap_1();
        if selected {
            content_row = content_row.child(
                div()
                    .flex_none()
                    .size(px(16.))
                    .rounded_sm()
                    .overflow_hidden()
                    .child(match thumbnail {
                        Some(image) => img(ImageSource::Render(image))
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                            .into_any_element(),
                        None => Icon::new(IconName::Image)
                            .size(tokens::ICON_BAR)
                            .text_color(cx.theme().muted_foreground)
                            .into_any_element(),
                    }),
            );
        }
        let trigger = trigger
            .dropdown_caret(false)
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .child(
                content_row
                    .child(div().w_full().min_w_0().truncate().child(label))
                    .child(Icon::new(IconName::ChevronDown).size(tokens::ICON_ROW)),
            );
        let content = picker.clone();
        h_flex()
            .id(id)
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                div().flex_1().min_w_0().child(
                    Popover::<AssetPicker>::new("picker-popover")
                        .anchor(anchor)
                        .trigger_style(div().w_full().style().clone())
                        .trigger(trigger)
                        .content(move |_, _| content.clone()),
                ),
            )
            .when(can_reveal, |row| {
                row.child(
                    div().flex_none().child(
                        Button::new("reveal-asset")
                            .icon(IconName::FolderOpen)
                            .xsmall()
                            .ghost()
                            .tooltip("Show in project files")
                            .on_click(move |_, window, cx| {
                                use plugin_editor_api::RevealAsset;

                                let picker = picker.read(cx);
                                let Some(Some(path)) = picker
                                    .thumbnail_requested
                                    .get(&picker.selected_path)
                                    .cloned()
                                else {
                                    return;
                                };
                                let request = RevealAsset {
                                    path,
                                    project_root: picker.project_root.clone(),
                                };
                                // Use the host's action type even when the picker
                                // is rendered from a dynamically loaded plugin.
                                if let Ok(params) = serde_json::to_value(request) {
                                    if let Ok(action) =
                                        cx.build_action(RevealAsset::name_for_type(), Some(params))
                                    {
                                        window.dispatch_action(action, cx);
                                    }
                                }
                            }),
                    ),
                )
            })
    }
}

impl AssetPicker {
    /// List the project's files in a task. They come from the file index,
    /// which may have to be opened (and filled) first. Asked again when the
    /// list is drawn and files changed since, so it offers a file made after
    /// the picker was.
    fn list_assets(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.project_root.clone().filter(|_| !self.listing) else {
            return;
        };
        self.listing = true;
        // Read before the files are: a change during the listing moves it on.
        self.listed = engine_fs::events::generation();
        let queries = self.queries.clone();
        cx.in_task(
            TaskDescription::new("List assets for a picker", "assets", TaskDuration::Short),
            move |_| query_assets(&root, &queries),
            |picker: &mut Self, paths, cx| {
                picker.listing = false;
                picker.set_assets(paths, cx);
            },
        )
        .detach();
    }

    /// Offer the built-ins and `paths`, after Create and in path order.
    fn set_assets(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        let offered: BTreeSet<String> = self.builtins.iter().cloned().chain(paths).collect();
        let items: Vec<AssetItem> = self
            .create_action
            .is_some()
            .then(AssetItem::create)
            .into_iter()
            .chain(offered.into_iter().map(AssetItem::of))
            .collect();
        if items != self.items {
            self.items = items;
            self.searchable_list
                .update(cx, |list, cx| list.set_items(self.items.clone(), cx));
        }
        cx.notify();
    }

    /// Include Create as the first result when it matches the search.
    pub fn with_create_action(
        mut self,
        action: impl Fn(&mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        self.create_action = Some(std::rc::Rc::new(action));
        self.items.insert(0, AssetItem::create());
        self.searchable_list
            .update(cx, |list, cx| list.set_items(self.items.clone(), cx));
        self
    }

    /// Build a picker trigger with a thumbnail and a separate reveal button.
    pub fn control(
        picker: Entity<Self>,
        id: impl Into<ElementId>,
        anchor: Corner,
        trigger: Button,
        label: impl Into<SharedString>,
    ) -> impl IntoElement {
        AssetPickerControl {
            picker,
            id: id.into(),
            anchor,
            trigger,
            label: label.into(),
        }
    }

    pub fn new(
        selected_path: impl Into<String>,
        builtins: Vec<String>,
        project_root: Option<PathBuf>,
        queries: Vec<AssetQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let selected_path = selected_path.into();
        let builtins: BTreeSet<String> = builtins.iter().map(normalize_asset_path).collect();
        let items: Vec<AssetItem> = builtins.iter().cloned().map(AssetItem::of).collect();

        // Engine assets root: current working directory + "assets" (where builtins live).
        let engine_assets_root = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("assets");

        // Thumbnail cache root: project root if available, else cwd.
        let thumbnail_cache_root = project_root.clone().unwrap_or_else(|| {
            engine_assets_root
                .parent()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
        });

        let thumbnails: std::rc::Rc<
            std::cell::RefCell<std::collections::HashMap<String, Arc<gpui::RenderImage>>>,
        > = Default::default();
        let (image_map, picker) = (thumbnails.clone(), cx.weak_entity());
        let searchable_list = cx.new(|cx| {
            AssetSearchableList::new(
                window,
                cx,
                items.clone(),
                |item| item.display_name.clone(),
                |item| item.path.clone().unwrap_or_default(),
            )
            .with_image_getter(move |item| {
                image_map
                    .borrow()
                    .get(item.path.as_deref()?)
                    .cloned()
                    .map(ImageSource::Render)
            })
            .with_placeholder_icon(|item| {
                if item.path.is_none() {
                    IconName::Plus
                } else {
                    IconName::Cube
                }
            })
            // Thumbnails are only made for what is on screen: a project can hold
            // thousands of images and rendering them all at once freezes the editor.
            .with_visible_callback(move |visible, cx| {
                for item in visible {
                    let Some(path) = item.path.clone() else {
                        continue;
                    };
                    picker
                        .update(cx, |picker, cx| picker.ensure_thumbnail(path, cx))
                        .ok();
                }
            })
            .with_empty_text("No matching assets")
            .with_max_width(px(360.0))
            .with_max_height(px(420.0))
        });

        let subscriptions = vec![cx.subscribe_in(
            &searchable_list,
            window,
            |this, _, event: &AssetSearchableListEvent<AssetItem>, window, cx| {
                if let AssetSearchableListEvent::Select(item) = event {
                    if let Some(path) = &item.path {
                        this.selected_path = path.clone();
                        this.ensure_thumbnail(path.clone(), cx);
                        cx.emit(AssetPickedEvent);
                    } else if let Some(action) = this.create_action.clone() {
                        window.defer(cx, move |window, cx| action(window, cx));
                    }
                    cx.emit(DismissEvent);
                }
            },
        )];

        let mut picker = Self {
            searchable_list,
            create_action: None,
            thumbnails,
            items,
            builtins,
            queries,
            listed: 0,
            listing: false,
            thumbnail_requested: Default::default(),
            project_root,
            engine_assets_root,
            thumbnail_cache_root,
            selected_path,
            _subscriptions: subscriptions,
        };

        picker.list_assets(cx);

        // Pre-warm the thumbnail for the currently selected asset so the
        // trigger field shows the image without needing to open the dropdown.
        let sel = picker.selected_path.clone();
        if !sel.is_empty() {
            picker.ensure_thumbnail(sel, cx);
        }

        picker
    }

    pub fn selected_path(&self) -> &str {
        &self.selected_path
    }

    /// Resolve the selected project's stable, kind-matched asset ID into a typed reference.
    /// The owning asset loader is responsible for recording its embedded ID
    /// in the project index before this is called.
    pub fn selected_asset_ref<K: pulsar_reflection::AssetKind>(
        &self,
    ) -> Option<pulsar_reflection::AssetRef<K>> {
        let root = self.project_root.as_ref()?;
        let index = engine_fs::open_project_file_index(root).ok()??;
        let path = Path::new(&self.selected_path);
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        };
        if !K::accepts_path(&path) {
            return None;
        }
        let ids = index.asset_ids_for_path_kind(&path, K::KIND).ok()?;
        ids.iter()
            .find_map(|id| pulsar_reflection::AssetRef::parse(id))
    }

    /// Return the selected asset's typed reference, creating a durable ID for
    /// plain file assets that do not embed one (for example PNG images).
    pub fn selected_or_create_asset_ref<K: pulsar_reflection::AssetKind>(
        &self,
    ) -> Option<pulsar_reflection::AssetRef<K>> {
        if let Some(reference) = self.selected_asset_ref::<K>() {
            return Some(reference);
        }
        let root = self.project_root.as_ref()?;
        let index = engine_fs::open_project_file_index(root).ok()??;
        let path = Path::new(&self.selected_path);
        if !K::accepts_path(path) {
            return None;
        }
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        };
        let id = index.ensure_typed_asset_id(K::KIND, &path).ok()?;
        pulsar_reflection::AssetRef::parse(&id)
    }

    /// Resolve a typed reference through the project's file index.
    pub fn resolve_asset_ref_path<K: pulsar_reflection::AssetKind>(
        project_root: &Path,
        reference: &pulsar_reflection::AssetRef<K>,
    ) -> Option<PathBuf> {
        resolve_link(project_root, K::KIND, reference.as_str())
    }

    /// Point the picker at a path chosen elsewhere, without emitting
    /// [`AssetPickedEvent`].
    ///
    /// Used when the owning editor learns the value changed externally (a mesh
    /// dropped into the viewport, an undo) and needs the picker's highlight to
    /// follow along.
    pub fn set_selected_path(&mut self, path: impl Into<String>) {
        self.selected_path = path.into();
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Public accessors
    // ─────────────────────────────────────────────────────────────────────────

    /// Return the cached thumbnail for `path` if one has already been loaded.
    /// Returns `None` while still loading or for unsupported file types.
    pub fn thumbnail_for_path(&self, path: &str) -> Option<Arc<gpui::RenderImage>> {
        self.thumbnails.borrow().get(path).cloned()
    }

    /// Request a thumbnail for a palette tile without opening the picker.
    /// Observe this entity to redraw when the shared thumbnail service completes.
    pub fn request_thumbnail(&mut self, path: &str, cx: &mut Context<Self>) {
        if path.is_empty() || self.thumbnail_requested.contains_key(path) {
            return;
        }
        if !self
            .items
            .iter()
            .any(|item| item.path.as_deref() == Some(path))
        {
            self.items.push(AssetItem {
                display_name: Path::new(path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string()),
                path: Some(path.to_string()),
            });
        }
        self.ensure_thumbnail(path.to_string(), cx);
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Thumbnail loading
    // ─────────────────────────────────────────────────────────────────────────

    /// Spawn a background thumbnail task for `path` if not already in flight.
    fn ensure_thumbnail(&mut self, path: String, cx: &mut Context<Self>) {
        if self.thumbnail_requested.contains_key(&path) {
            return;
        }
        self.thumbnail_requested.insert(path.clone(), None);
        let (project_root, engine_assets_root) =
            (self.project_root.clone(), self.engine_assets_root.clone());
        let asked = path.clone();
        cx.in_task(
            TaskDescription::new("Find an asset's file", "assets", TaskDuration::Short),
            move |_| resolve_path(&asked, project_root.as_deref(), &engine_assets_root),
            move |picker: &mut Self, found, cx| {
                let Some(found) = found else {
                    return;
                };
                picker
                    .thumbnail_requested
                    .insert(path.clone(), Some(found.clone()));
                picker.load_thumbnail(path, found, cx);
                cx.notify();
            },
        )
        .detach();
    }

    fn load_thumbnail(&mut self, path: String, abs_path: PathBuf, cx: &mut Context<Self>) {
        let cache_root = self.thumbnail_cache_root.clone();
        let (tx, rx) = smol::channel::bounded::<Option<Arc<image::RgbaImage>>>(1);

        crate::asset_thumbnails::register_thumbnail_renderers();
        crate::thumbnails::service().request(abs_path, cache_root, move |rgba| {
            // The picker may have closed; its thumbnail is then not wanted.
            let _ = smol::block_on(tx.send(rgba));
        });

        let path_key = path;
        cx.spawn(async move |this, cx| {
            let Ok(Some(rgba)) = rx.recv().await else {
                return;
            };

            let render_image = Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                image::Frame::new((*rgba).clone())
            ]));

            let _ = cx.update(|cx| {
                this.update(cx, |picker, cx| {
                    picker
                        .thumbnails
                        .borrow_mut()
                        .insert(path_key, render_image);
                    // Redraw the rows; the items themselves haven't changed.
                    picker.searchable_list.update(cx, |_, cx| cx.notify());
                    cx.notify();
                })
            });
        })
        .detach();
    }
}

/// The file a path the picker holds names. Tries: as-is (if already absolute),
/// then under the project, then under the engine's assets. Asks the disk.
fn resolve_path(
    relative: &str,
    project_root: Option<&Path>,
    engine_assets_root: &Path,
) -> Option<PathBuf> {
    let exists = |path: &Path| engine_fs::virtual_fs::exists(path).unwrap_or(false);
    let p = Path::new(relative);
    if (p.is_absolute() || engine_fs::is_cloud_path(p)) && exists(p) {
        return Some(p.to_path_buf());
    }
    if let Some(root) = project_root {
        let candidate = root.join(relative);
        if exists(&candidate) {
            return Some(candidate);
        }
    }
    let candidate = engine_assets_root.join(relative);
    exists(&candidate).then_some(candidate)
}

/// The typed references resolved, as of one
/// [`asset_link_generation`](engine_fs::asset_link_generation).
#[derive(Default)]
struct ResolvedLinks {
    generation: u64,
    paths: HashMap<(PathBuf, &'static str, String), Option<PathBuf>>,
}

static RESOLVED_LINKS: LazyLock<Mutex<ResolvedLinks>> = LazyLock::new(Default::default);

/// What [`resolve_link`] remembers about a link. Asks no index, so the UI
/// thread may call it.
fn known_link(project_root: &Path, kind: &'static str, id: &str) -> Option<Option<PathBuf>> {
    let links = RESOLVED_LINKS.lock().unwrap_or_else(|p| p.into_inner());
    if links.generation != engine_fs::asset_link_generation() {
        return None;
    }
    let key = (project_root.to_path_buf(), kind, id.to_owned());
    links.paths.get(&key).cloned()
}

/// Follows the link a property editor shows to its file. The file index is
/// opened and queried in an editor task, never while the editor is built or
/// synced.
#[derive(Default)]
pub(crate) struct LinkLookup {
    /// The link last looked up in a task, and the
    /// [`engine_fs::asset_link_generation`] then: not asked again until links
    /// change, even when no index answered.
    asked: Option<(String, u64)>,
    /// The lookup in flight. Dropping it drops its answer.
    load: Option<Task<()>>,
}

impl LinkLookup {
    /// The file `id` names, if it is known now. Otherwise `apply` gets it
    /// later (empty when the link names no file), and must call
    /// [`Self::finish`].
    pub(crate) fn follow<V: 'static>(
        &mut self,
        project_root: &Path,
        kind: &'static str,
        id: &str,
        cx: &mut Context<V>,
        apply: impl FnOnce(&mut V, String, &mut Context<V>) + 'static,
    ) -> Option<String> {
        let path_text = |path: Option<PathBuf>| {
            path.map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        if let Some(path) = known_link(project_root, kind, id) {
            self.cancel();
            return Some(path_text(path));
        }
        let asked = (id.to_owned(), engine_fs::asset_link_generation());
        if self.asked.as_ref() == Some(&asked) {
            return None;
        }
        self.asked = Some(asked);
        let (root, id) = (project_root.to_path_buf(), id.to_owned());
        self.load = Some(cx.in_task(
            TaskDescription::new("Find a linked asset", "assets", TaskDuration::Short),
            move |_| resolve_link(&root, kind, &id),
            move |view: &mut V, path, cx| apply(view, path_text(path), cx),
        ));
        None
    }

    /// The answer of a lookup has arrived.
    pub(crate) fn finish(&mut self) {
        self.load = None;
    }

    /// The editor shows something else now: drop the lookup.
    pub(crate) fn cancel(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn pending(&self) -> bool {
        self.load.is_some()
    }
}

/// The project file carrying `id` of `kind`. A property editor asks on every
/// sync of its value, so the index answers once until it says links changed.
fn resolve_link(project_root: &Path, kind: &'static str, id: &str) -> Option<PathBuf> {
    // Read before the index is asked: a change during the lookup moves it on.
    let generation = engine_fs::asset_link_generation();
    let key = (project_root.to_path_buf(), kind, id.to_owned());
    {
        let mut links = RESOLVED_LINKS.lock().unwrap_or_else(|p| p.into_inner());
        if links.generation != generation {
            links.generation = generation;
            links.paths.clear();
        }
        if let Some(path) = links.paths.get(&key) {
            return path.clone();
        }
    }
    // Not remembered while no index answers.
    let index = engine_fs::open_project_file_index(project_root).ok()??;
    let path = index.path_for_asset_id_kind(kind, id).ok()?;
    let mut links = RESOLVED_LINKS.lock().unwrap_or_else(|p| p.into_inner());
    if links.generation == generation {
        links.paths.insert(key, path.clone());
    }
    path
}

impl Render for AssetPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.listed != engine_fs::events::generation() {
            self.list_assets(cx);
        }
        self.searchable_list.clone()
    }
}

fn query_assets(project_root: &Path, queries: &[AssetQuery]) -> Vec<String> {
    if let Ok(Some(index)) = engine_fs::open_project_file_index(project_root) {
        let mut out = BTreeSet::new();
        for query in queries {
            let indexed = match query {
                AssetQuery::Extension(extension) => index.query(&engine_fs::FileIndexQuery {
                    extension: Some(extension.clone()),
                    ..Default::default()
                }),
                AssetQuery::FileType(file_type_id) => index.query(&engine_fs::FileIndexQuery {
                    file_type_id: Some(file_type_id.clone()),
                    ..Default::default()
                }),
                AssetQuery::FolderMarker(marker_file) => index.query(&engine_fs::FileIndexQuery {
                    name_equals: Some(marker_file.clone()),
                    ..Default::default()
                }),
            };
            let Ok(indexed) = indexed else {
                continue;
            };
            match query {
                AssetQuery::FolderMarker(_) => {
                    for entry in indexed {
                        if let Some(parent) = Path::new(&entry.path).parent() {
                            if !parent.as_os_str().is_empty() {
                                out.insert(normalize_asset_path(parent.to_string_lossy()));
                            }
                        }
                    }
                }
                _ => {
                    out.extend(
                        indexed
                            .into_iter()
                            .map(|entry| normalize_asset_path(entry.path)),
                    );
                }
            }
        }
        return out.into_iter().filter(|path| is_offered(path)).collect();
    }

    let extensions: std::collections::HashSet<String> = queries
        .iter()
        .filter_map(|q| match q {
            AssetQuery::Extension(ext) => Some(ext.trim_start_matches('.').to_ascii_lowercase()),
            _ => None,
        })
        .collect();

    let folder_markers: Vec<&str> = queries
        .iter()
        .filter_map(|query| match query {
            AssetQuery::FolderMarker(marker) => Some(marker.as_str()),
            _ => None,
        })
        .collect();

    if extensions.is_empty() && folder_markers.is_empty() {
        return vec![];
    }

    // Single manifest walk — far cheaper than one walk per extension.
    let Ok(entries) = engine_fs::virtual_fs::manifest(project_root) else {
        return vec![];
    };

    let mut out = BTreeSet::new();
    for entry in entries {
        if entry.is_dir {
            if folder_markers.iter().any(|marker| {
                engine_fs::virtual_fs::exists(&project_root.join(&entry.path).join(marker))
                    .unwrap_or(false)
            }) {
                out.insert(normalize_asset_path(&entry.path));
            }
            continue;
        }
        let matches = std::path::Path::new(&entry.path)
            .extension()
            .and_then(|x| x.to_str())
            .map(|x| extensions.contains(x.to_ascii_lowercase().as_str()))
            .unwrap_or(false);
        if matches {
            out.insert(normalize_asset_path(&entry.path));
        }
    }

    out.into_iter().filter(|path| is_offered(path)).collect()
}

/// Whether a project-relative path is one of the project's assets: not the
/// editor's own data (`.pulsar`, which holds the trash) or build output
/// (`target`, which holds cooked copies).
fn is_offered(path: &str) -> bool {
    !matches!(path.split('/').next(), Some(".pulsar" | "target"))
}

fn normalize_asset_path(path: impl AsRef<str>) -> String {
    path.as_ref().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::{is_offered, AssetPicker};
    use editor_task_queue::{blocking_snapshots, register_current_thread, ThreadRole, ThreadSpec};
    use gpui::{AppContext as _, TestAppContext};
    use pulsar_reflection::{AssetKind as _, AssetRef, SkeletonAssetKind};

    /// UI-thread file and index calls the picker has made.
    fn blocked() -> u64 {
        blocking_snapshots()
            .iter()
            .filter(|site| site.location.file().ends_with("asset_picker.rs"))
            .map(|site| site.count)
            .sum()
    }

    #[gpui::test]
    fn the_picker_looks_for_no_file_and_asks_for_no_link_twice(cx: &mut TestAppContext) {
        let _ui = register_current_thread(ThreadSpec::new("test-ui", ThreadRole::Main));
        cx.executor().allow_parking();
        cx.update(ui::init);

        let before = blocked();
        // Under a `Root`, as in the editor: the picker's search field reads it.
        let _window = cx.add_window_view(|window, cx| {
            let picker = cx.new(|cx| {
                AssetPicker::new("missing.png", Vec::new(), None, Vec::new(), window, cx)
            });
            ui::Root::new(picker.into(), window, cx)
        });
        assert_eq!(
            blocked(),
            before,
            "the selected file is looked for in a task"
        );

        let dir = std::env::temp_dir().join(format!("picker_links_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("body.skeleton");
        std::fs::write(&file, "{}").unwrap();
        let id = "7c1d9e42-3a5b-4f60-9b8e-1d2c3e4f5a6b";
        let reference = AssetRef::<SkeletonAssetKind>::parse(id).unwrap();
        let resolve = || AssetPicker::resolve_asset_ref_path(&dir, &reference);
        assert!(resolve().is_none(), "not indexed yet");

        let index = engine_fs::open_project_file_index(&dir).unwrap().unwrap();
        index
            .record_typed_asset_id(SkeletonAssetKind::KIND, id, &file)
            .unwrap();
        assert!(resolve().is_some(), "resolved once the links changed");
        let asked = blocked();
        assert!(resolve().is_some());
        assert_eq!(blocked(), asked, "answered from what was resolved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn the_list_follows_files_made_and_deleted_after_the_picker(cx: &mut TestAppContext) {
        let _ui = register_current_thread(ThreadSpec::new("test-ui", ThreadRole::Main));
        cx.executor().allow_parking();
        cx.update(ui::init);

        let dir = std::env::temp_dir().join(format!("picker_new_files_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("old.tileset"), "{}").unwrap();

        let root = dir.clone();
        let mut picker = None;
        let (_, window) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let queries = vec![super::AssetQuery::extension("tileset")];
                AssetPicker::new("", Vec::new(), Some(root), queries, window, cx)
            });
            picker = Some(view.clone());
            ui::Root::new(view.into(), window, cx)
        });
        let picker = picker.unwrap();
        let mut offers = |expected: &[&str]| {
            let start = std::time::Instant::now();
            loop {
                // Drawing the list is what asks for the files again.
                window.update(|window, _| window.refresh());
                window.run_until_parked();
                let offered: Vec<String> = picker.read_with(window, |picker, _| {
                    picker
                        .items
                        .iter()
                        .filter_map(|item| item.path.clone())
                        .collect()
                });
                if offered == expected {
                    return;
                }
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(30),
                    "offered {offered:?}, expected {expected:?}"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        offers(&["old.tileset"]);

        engine_fs::virtual_fs::write_file(&dir.join("new.tileset"), b"{}").unwrap();
        offers(&["new.tileset", "old.tileset"]);

        engine_fs::virtual_fs::delete_path(&dir.join("old.tileset")).unwrap();
        offers(&["new.tileset"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[derive(Default)]
    struct Slot {
        link: super::LinkLookup,
        path: String,
    }

    #[gpui::test]
    fn an_editor_follows_a_link_in_a_task(cx: &mut TestAppContext) {
        cx.executor().allow_parking();

        let dir = std::env::temp_dir().join(format!("picker_follow_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("body.skeleton");
        std::fs::write(&file, "{}").unwrap();
        let id = "2f8b6a10-9c4d-4e21-8a57-6d0e1b3c5f79";
        let index = engine_fs::open_project_file_index(&dir).unwrap().unwrap();
        index
            .record_typed_asset_id(SkeletonAssetKind::KIND, id, &file)
            .unwrap();
        // From here on as the UI thread. The calls it must not make are counted
        // by the test above, for all tests of this file together.
        let _ui = register_current_thread(ThreadSpec::new("test-ui", ThreadRole::Main));

        let slot = cx.new(|_| Slot::default());
        let follow = |slot: &mut Slot, cx: &mut gpui::Context<Slot>| {
            slot.link.follow(
                &dir,
                SkeletonAssetKind::KIND,
                id,
                cx,
                |slot: &mut Slot, path, _| {
                    slot.link.finish();
                    slot.path = path;
                },
            )
        };
        assert_eq!(slot.update(cx, follow), None, "asked for in a task");
        let started = std::time::Instant::now();
        while slot.read_with(cx, |slot, _| slot.link.pending()) {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(30),
                "the link was not resolved"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
            cx.run_until_parked();
        }
        let path = slot.read_with(cx, |slot, _| slot.path.clone());
        assert!(path.ends_with("body.skeleton"), "resolved to {path:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trash_and_build_output_are_not_offered() {
        assert!(is_offered("scene/a.level"));
        assert!(is_offered("targets/a.level"));
        assert!(!is_offered(".pulsar/trash/1/scene/a.level"));
        assert!(!is_offered("target/pie/play.level"));
    }
}
