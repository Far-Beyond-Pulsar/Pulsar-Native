use std::collections::HashSet;
use std::path::PathBuf;
use ui_common::tokens;

use editor_task_queue::{TaskDescription, TaskDuration};

use gpui::prelude::FluentBuilder;
use gpui::*;
use pulsar_project::external;
use pulsar_project::local_plugins::editor::{self, LoadState};
use pulsar_project::local_plugins::{self, TrustStore};
use pulsar_project::package_plugins;
use ui::Sizable;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState, TextInput},
    tab::TabBar,
    v_flex, ActiveTheme as _, Icon, IconName, Selectable as _, StyledExt, TitleBar,
};
use ui_common::chrome;
use ui_common::in_task::InTask as _;
use ui_common::PulsarWindowExt as _;

use crate::components::{
    detail_rows, fixed_rows, render_detail_row, render_empty_state, render_facts,
    render_plugin_item, DetailRow,
};
use crate::handlers;
use crate::license_window::{LicenseRequest, LicenseWindow, VendorFiles};
use crate::model::{Entry, EntryKind, Extensions, Filter, ListRow, PackageState, Section, Sort};
use crate::packages::{warning_line, Packages};
use crate::page::{self, Tab};

/// Below this width the viewer switches from side-by-side list and details to
/// one pane at a time (the list, then an entry's details on click): narrow
/// enough that both panes cannot share the space, e.g. the sidebar's drawer.
/// The same rule applies wherever the view is laid out — standalone window or
/// embedded panel — so there is only one layout to keep in step.
const NARROW_BREAKPOINT: f32 = 760.;

/// Below this width of the details pane, the links and facts stand above the
/// README rather than beside it.
const PANE_NARROW_BREAKPOINT: f32 = 640.;

/// The Extensions viewer: every installed plugin, loaded plugin library and
/// the engine's own registrations, with what each contributes and the
/// contracts it provides and requires, all from one catalog snapshot
/// ([`crate::model::Extensions`]).
pub struct PluginManagerWindow {
    pub(crate) model: Extensions,
    pub(crate) selected: Option<String>,
    /// Whether the view is laid out narrower than [`NARROW_BREAKPOINT`] px
    /// (measured each frame from the width it is given).
    narrow: bool,
    /// In the narrow layout, whether the details pane shows instead of the
    /// list. Reset when the layout goes back to wide.
    pub(crate) detail_open: bool,
    /// Whether the view is embedded in another surface (the editor's sidebar)
    /// rather than crowning its own window: its title bar then hides the
    /// window controls instead of showing them.
    embedded: bool,
    /// The selected entry's sections, and the measured list that shows them.
    detail_rows: Vec<DetailRow>,
    details: ListState,
    details_scrollbar: ui::scroll::ScrollbarState,
    /// The tab of the selected entry's page, and whether its developer section
    /// is open.
    tab: Tab,
    developers: bool,
    /// The entry and search the tab was chosen for: a reload keeps it.
    page_of: (Option<String>, String),
    /// Whether the pane that shows a page is too narrow for a column beside
    /// the README (measured each frame).
    pub(crate) pane_narrow: bool,
    visible: Vec<usize>,
    /// The rows of the list that shows them: group headings and entries.
    rows: Vec<ListRow>,
    list: ListState,
    list_scrollbar: ui::scroll::ScrollbarState,
    /// The groups the person closed.
    closed: HashSet<Section>,
    search_input: Entity<InputState>,
    search_query: String,
    filter: Filter,
    sort: Sort,
    /// What the shown data was loaded from: the plugin manager's revision
    /// and the project's enabled set (`pulsar_plugins::generation`). The
    /// window reloads when either changes ([`PluginManagerWindow::reload_if_changed`]).
    loaded_from: Revision,
    /// The open project's own plugins, when it has any.
    pub(crate) project: Option<ProjectExtensions>,
    /// The project's packages from GitHub.
    pub(crate) packages: Packages,
    /// The Recommended section.
    pub(crate) recommended: crate::recommend::Section,
    /// The read of the catalog in flight: one at a time.
    catalog_task: Option<Task<()>>,
    /// Something changed while it ran, so what it brings may be old.
    reload_again: bool,
    /// Why the last change of trust failed, until a read shows it.
    trust_error: Option<String>,
    _search_subscription: Subscription,
    pub(crate) focus_handle: FocusHandle,
}

/// The revision of what the window shows: the plugin manager's plugin set,
/// the project's enabled plugins, how its own plugins are loading and what
/// they have of their vendors' files.
type Revision = (usize, u64, u64, u64);

fn current_revision() -> Revision {
    let installed = plugin_manager::global().map_or(0, |pm| pm.read().revision());
    (
        installed,
        pulsar_plugins::generation(),
        editor::revision(),
        external::revision(),
    )
}

/// The open project's own plugins, and whether the user allowed them.
pub(crate) struct ProjectExtensions {
    pub(crate) root: PathBuf,
    /// How many can be built.
    pub(crate) buildable: usize,
    /// It has crates in `native/`, whose libraries its game loads.
    pub(crate) has_native_crates: bool,
    pub(crate) allowed: bool,
    /// The names of those the Build button would build
    /// (`editor::Plan::to_build`).
    pub(crate) to_build: Vec<String>,
    /// Those that cannot be built, and why.
    pub(crate) blocked: Vec<Blocked>,
    /// Why the last attempt to change that failed.
    pub(crate) error: Option<String>,
}

/// A project plugin that cannot be built for the editor.
pub(crate) struct Blocked {
    /// Which, and why.
    message: String,
    /// What it takes, when that is a vendor's license or files.
    license: Option<LicenseRequest>,
    /// The package whose native code to review, when that is what it takes.
    review: Option<String>,
}

impl Blocked {
    fn of(refused: editor::Refused, model: &Extensions) -> Self {
        let name = name_of(&refused.id, model);
        Self {
            message: format!("{name} cannot be built for the editor: {}", refused.why),
            review: refused.review,
            license: model
                .waits_for(&refused.id)
                .map(|files| files.request.clone()),
        }
    }
}

/// What the window calls the plugin `id`.
fn name_of<'a>(id: &'a str, model: &'a Extensions) -> &'a str {
    model.entry(id).map_or(id, |entry| entry.name.as_str())
}

/// The catalog now, with the plugin libraries the manager loaded, and the
/// open project's own plugins.
fn load() -> (Extensions, Option<ProjectExtensions>) {
    let catalog = match plugin_manager::global() {
        Some(manager) => manager.read().catalog(),
        None => plugin_manager::CatalogSnapshot::snapshot(),
    };
    let mut model = Extensions::from_snapshot(&catalog);
    model.add_installed_externals(pulsar_plugins::installed(), &TrustStore::user().external());
    let Some(root) = engine_state::get_project_path().map(PathBuf::from) else {
        return (model, None);
    };
    for (package, plugin) in package_plugins::needing_files(&root, &TrustStore::user()) {
        let files = VendorFiles::of(&plugin, &TrustStore::user().external());
        model
            .package_files
            .entry(package)
            .or_default()
            .extend(files);
    }
    let local = local_plugins::discover(&root);
    let allowed = TrustStore::user().allows(&root);
    let listed = engine_state::project_plugins(&root)
        .unwrap_or_else(pulsar_plugins::ProjectPlugins::of_unreadable);
    let statuses = editor::statuses(&root);
    // One the editor has loaded is in the catalog already.
    let mut unloaded = local.clone();
    unloaded.plugins.retain(|plugin| {
        !statuses
            .iter()
            .any(|status| status.id == plugin.descriptor.id && status.state == LoadState::Loaded)
    });
    model.add_project_plugins(&unloaded, allowed, &listed, &TrustStore::user().external());
    model.apply_build_status(&statuses);
    let plan = editor::plan(
        &root,
        &TrustStore::user(),
        pulsar_plugins::installed(),
        &listed,
    )
    .unwrap_or_default();
    // Nothing of its own, and no allowed package plugin still to load.
    let has_native_crates = local_plugins::has_native_crates(&root);
    if local.is_empty() && !has_native_crates && plan == editor::Plan::default() {
        return (model, None);
    }
    let project = ProjectExtensions {
        root,
        buildable: local.plugins.len(),
        has_native_crates,
        allowed,
        to_build: plan
            .to_build(&statuses)
            .into_iter()
            .map(|plugin| name_of(&plugin.id, &model).to_owned())
            .collect(),
        blocked: plan
            .refused
            .into_iter()
            .map(|refused| Blocked::of(refused, &model))
            .collect(),
        error: None,
    };
    (model, Some(project))
}

impl PluginManagerWindow {
    pub fn new_global(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search extensions, contributions and contracts…")
        });
        let search_subscription =
            cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.search_query = input.read(cx).text().to_string();
                    this.rebuild_visible();
                    cx.notify();
                }
            });
        let mut this = Self {
            model: Extensions::default(),
            selected: None,
            narrow: false,
            detail_open: false,
            embedded: false,
            detail_rows: Vec::new(),
            details: ListState::new(0, ListAlignment::Top, px(600.)),
            details_scrollbar: ui::scroll::ScrollbarState::default(),
            tab: Tab::default(),
            developers: false,
            page_of: (None, String::new()),
            pane_narrow: false,
            visible: Vec::new(),
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(600.)),
            list_scrollbar: ui::scroll::ScrollbarState::default(),
            closed: HashSet::new(),
            search_input,
            search_query: String::new(),
            filter: Filter::All,
            sort: Sort::Name,
            loaded_from: (0, 0, 0, 0),
            project: None,
            packages: Packages::new(window, cx),
            recommended: Default::default(),
            catalog_task: None,
            reload_again: false,
            trust_error: None,
            _search_subscription: search_subscription,
            focus_handle: cx.focus_handle(),
        };
        this.reload(cx);
        this
    }

    /// The view embedded in another surface, such as the editor's sidebar:
    /// same viewer, but its title bar hides the window controls.
    pub fn new_embedded(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self::new_global(window, cx);
        this.embedded = true;
        this
    }

    fn rebuild_visible(&mut self) {
        self.visible = self
            .model
            .visible(self.filter, &self.search_query, self.sort);
        let shown = |id: &String| {
            self.visible
                .iter()
                .any(|index| &self.model.entries[*index].id == id)
        };
        if !self.selected.as_ref().is_some_and(shown) {
            self.selected = self
                .visible
                .first()
                .map(|index| self.model.entries[*index].id.clone());
        }
        self.refresh_rows();
        self.refresh_details();
    }

    /// The list keeps its place while its rows stay the same.
    fn refresh_rows(&mut self) {
        let rows = self
            .model
            .rows(&self.visible, &self.search_query, &self.closed);
        if rows != self.rows {
            self.list.reset(rows.len());
            self.rows = rows;
        }
    }

    fn toggle_section(&mut self, section: Section, cx: &mut Context<Self>) {
        if !self.closed.remove(&section) {
            self.closed.insert(section);
        }
        let top = self.list.logical_scroll_top();
        self.refresh_rows();
        self.list.scroll_to(top);
        cx.notify();
    }

    pub(crate) fn select(&mut self, entry: Option<String>, cx: &mut Context<Self>) {
        let opens_detail = entry.is_some();
        if self.selected != entry {
            self.selected = entry;
            self.refresh_details();
        }
        // In the narrow layout a click navigates to the entry's details.
        if self.narrow {
            self.detail_open = opens_detail;
        }
        cx.notify();
    }

    /// The selected entry's sections, shown from the top. A newly selected
    /// entry or a new search opens the page where it belongs.
    fn refresh_details(&mut self) {
        let entry = self.selected.as_deref().and_then(|id| self.model.entry(id));
        if let Some(entry) = entry {
            let page_of = (self.selected.clone(), self.search_query.clone());
            if self.page_of != page_of {
                (self.tab, self.developers) = page::opens_at(entry, &self.search_query);
                self.page_of = page_of;
            }
            if !page::tabs(entry).contains(&self.tab) {
                self.tab = Tab::Details;
            }
        }
        self.detail_rows = entry
            .map(|entry| detail_rows(entry, self.tab, self.developers, self.pane_narrow))
            .unwrap_or_default();
        self.details.reset(self.detail_rows.len());
    }

    fn select_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.refresh_details();
        cx.notify();
    }

    /// Open or close the developer section, keeping the place in the page.
    pub(crate) fn toggle_developers(&mut self, cx: &mut Context<Self>) {
        self.developers = !self.developers;
        let Some(entry) = self.selected.as_deref().and_then(|id| self.model.entry(id)) else {
            return;
        };
        let rows = detail_rows(entry, self.tab, self.developers, self.pane_narrow);
        // Everything up to the heading, which is drawn again, stays.
        let keep = self
            .detail_rows
            .iter()
            .position(|row| *row == DetailRow::Developers)
            .unwrap_or_default();
        self.details
            .splice(keep..self.detail_rows.len(), rows.len() - keep);
        self.detail_rows = rows;
        cx.notify();
    }

    fn render_details(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let package = self
            .selected
            .as_deref()
            .and_then(|id| self.model.entry(id))
            .filter(|entry| entry.package.is_some())
            .cloned();
        if let Some(entry) = &package {
            if let Some(row) = &entry.package {
                return self.render_package_details(entry, row, window, cx);
            }
        }
        let Some(entry) = self
            .selected
            .as_deref()
            .and_then(|id| self.model.entry(id))
            .cloned()
        else {
            return div().into_any_element();
        };
        let fixed: Vec<AnyElement> = fixed_rows(&entry)
            .into_iter()
            .map(|row| render_detail_row(&entry, &self.model, row, self.developers, window, cx))
            .collect();
        let tabs = page::tabs(&entry);
        let selected = tabs.iter().position(|tab| *tab == self.tab).unwrap_or(0);
        let labels = tabs
            .iter()
            .map(|tab| (Some(SharedString::from(tab.label())), false))
            .collect();
        let shown = tabs.clone();
        let tab_bar = TabBar::new("plugin-tabs")
            .underline()
            .selected_index(selected)
            .build_tabs(tabs.len(), labels, move |ix, _, _| {
                ui::tab::Tab::new(shown[ix].label()).mr_5()
            })
            .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                if let Some(tab) = tabs.get(*ix) {
                    this.select_tab(*tab, cx);
                }
            }));
        let beside = (self.tab == Tab::Details && !self.pane_narrow).then(|| {
            div()
                .id("plugin-facts")
                .w(px(220.))
                .flex_shrink_0()
                .h_full()
                .overflow_y_scroll()
                .p_3()
                .border_l_1()
                .border_color(cx.theme().border.opacity(0.7))
                .child(render_facts(&entry, cx))
        });
        let rows = div()
            .relative()
            .size_full()
            .child(
                list(
                    self.details.clone(),
                    cx.processor(|this, ix: usize, window, cx| {
                        let (Some(row), Some(entry)) = (
                            this.detail_rows.get(ix).copied(),
                            this.selected
                                .as_deref()
                                .and_then(|id| this.model.entry(id))
                                .cloned(),
                        ) else {
                            return div().into_any_element();
                        };
                        render_detail_row(&entry, &this.model, row, this.developers, window, cx)
                    }),
                )
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .bottom_0()
                    .w(px(12.))
                    .child(ui::scroll::Scrollbar::vertical(
                        &self.details_scrollbar,
                        &self.details,
                    )),
            )
            .into_any_element();

        v_flex()
            .size_full()
            .child(measure_pane(cx))
            .child(
                div()
                    .id("plugin-above-tabs")
                    .w_full()
                    .flex_shrink_0()
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .children(fixed),
            )
            .child(div().w_full().flex_shrink_0().px_5().child(tab_bar))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(div().flex_1().min_w_0().h_full().pt_3().child(rows))
                    .children(beside),
            )
            .into_any_element()
    }

    fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.filter = filter;
        self.rebuild_visible();
        cx.notify();
    }

    fn toggle_sort(&mut self, cx: &mut Context<Self>) {
        self.sort = match self.sort {
            Sort::Name => Sort::Contributions,
            Sort::Contributions => Sort::Name,
        };
        self.rebuild_visible();
        cx.notify();
    }

    /// Change whether the open project's plugins are allowed, and show the
    /// result (or why it failed).
    pub(crate) fn change_trust(
        &mut self,
        change: fn(&TrustStore, &std::path::Path) -> Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.project.as_ref().map(|project| project.root.clone()) else {
            return;
        };
        let result = change(&TrustStore::user(), &root);
        // Allowing builds them for the editor too (does nothing otherwise).
        crate::load_project_plugins(cx);
        self.trust_error = result.err();
        self.reload(cx);
        cx.notify();
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        // Tries the ones that failed again.
        crate::load_project_plugins(cx);
        // Reads the packages again.
        crate::packages::changed();
        self.reload(cx);
        cx.notify();
    }

    /// Reload when the plugins changed since the data was loaded: a plugin
    /// library finished installing after the window opened, or another
    /// project (with other plugins enabled) was opened. Checked each time the
    /// window draws; both counters are atomic reads.
    fn reload_if_changed(&mut self, cx: &mut Context<Self>) {
        if current_revision() != self.loaded_from {
            self.reload(cx);
        }
    }

    /// Read what the window shows again, in a task: it walks the project's
    /// plugin folders and asks what is on disk of each. What is shown stays
    /// until the new data arrives.
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        self.loaded_from = current_revision();
        if self.catalog_task.is_some() {
            self.reload_again = true;
            return;
        }
        self.catalog_task = Some(cx.try_in_task(
            TaskDescription::new("Read the extensions", "plugins", TaskDuration::Short),
            |_| load(),
            |this, read, cx| {
                this.catalog_task = None;
                let again = std::mem::take(&mut this.reload_again);
                let (model, mut project) = match read {
                    Ok(read) => read,
                    // What is shown stays. Only a change asks again: a read
                    // that keeps failing must not be retried forever.
                    Err(failed) => {
                        if let Some(project) = this.project.as_mut() {
                            project.error = Some(failed.to_string());
                        }
                        if again {
                            this.reload(cx);
                        }
                        cx.notify();
                        return;
                    }
                };
                // A read that started before the change of trust does not
                // consume its error: the one asked for after it shows it.
                if let Some(project) = project.as_mut() {
                    project.error = if again {
                        this.trust_error.clone()
                    } else {
                        this.trust_error.take()
                    };
                }
                (this.model, this.project) = (model, project);
                this.model
                    .add_packages(&this.packages.overview, &this.packages.session.updates);
                this.rebuild_visible();
                if again {
                    this.reload(cx);
                }
                cx.notify();
            },
        ));
    }
}

/// Measures the width of the pane that shows a page, for
/// [`PluginManagerWindow::pane_narrow`]. It takes no height.
pub(crate) fn measure_pane(cx: &mut Context<PluginManagerWindow>) -> impl IntoElement {
    let weak = cx.entity().downgrade();
    canvas(
        move |bounds, _, cx| {
            let Some(this) = weak.upgrade() else { return };
            this.update(cx, |this, cx| {
                let narrow = bounds.size.width < px(PANE_NARROW_BREAKPOINT);
                if this.pane_narrow != narrow {
                    this.pane_narrow = narrow;
                    this.refresh_details();
                    cx.notify();
                }
            });
        },
        |_, (), _, _| {},
    )
    .w_full()
    .h(px(0.))
}

impl Focusable for PluginManagerWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PluginManagerWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reload_if_changed(cx);
        self.sync_packages(cx);
        self.sync_recommended(cx);
        self.add_recommended(window, cx);
        let total = self
            .model
            .entries
            .iter()
            .filter(|entry| {
                !entry
                    .package
                    .as_ref()
                    .is_some_and(|row| row.state == PackageState::Missing)
            })
            .count();
        let selected = self
            .selected
            .as_ref()
            .and_then(|id| self.model.entry(id))
            .cloned();
        let search_input = self.search_input.clone();
        let filter = self.filter;
        let sort = self.sort;
        // "Updates" means nothing in a project without packages.
        let has_packages = self
            .model
            .entries
            .iter()
            .any(|entry| entry.kind == EntryKind::Package);
        let counts: Vec<(Filter, usize)> = Filter::ALL
            .into_iter()
            .filter(|filter| *filter != Filter::Updates || has_packages)
            .map(|filter| (filter, self.model.count(filter)))
            .collect();
        let package_buttons = self.render_package_buttons(cx);
        let package_banners = self.render_package_banners(cx);
        let package_pane = self.render_package_pane(window, cx);
        let recommended = self.render_recommended(cx);
        let narrow = self.narrow;

        // Measure the width this view is laid out at — a standalone window or
        // an embedded panel such as the sidebar's drawer. Zero height, so it
        // only feeds the narrow/wide choice below.
        let weak = cx.entity().downgrade();
        let measure = canvas(
            move |bounds, _, cx| {
                let Some(this) = weak.upgrade() else { return };
                this.update(cx, |this, cx| {
                    let narrow = bounds.size.width < px(NARROW_BREAKPOINT);
                    if this.narrow != narrow {
                        this.narrow = narrow;
                        if !narrow {
                            this.detail_open = false;
                        }
                        cx.notify();
                    }
                });
            },
            |_, (), _, _| {},
        )
        .w_full()
        .h(px(0.));

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(measure)
            .child(
                (if self.embedded {
                    TitleBar::new().embedded()
                } else {
                    TitleBar::new()
                })
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::Puzzle)
                                .size(tokens::ICON_BUTTON)
                                .text_color(cx.theme().primary),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(cx.theme().foreground)
                                .child("Extensions"),
                        )
                        .child(
                            div()
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .bg(cx.theme().secondary.opacity(0.45))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("{total} installed")),
                        )
                        .child(div().flex_1())
                        .children(package_buttons)
                        .child(
                            Button::new("refresh-plugins")
                                .icon(IconName::Refresh)
                                .ghost()
                                .xsmall()
                                .tooltip("Refresh the plugin catalog")
                                .on_click(cx.listener(handlers::on_refresh)),
                        ),
                ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(!narrow, |this| this.child(render_page_header(cx)))
                    .children(
                        self.project
                            .as_ref()
                            .filter(|project| {
                                // Package plugins alone have something to
                                // say only while one needs building or cannot.
                                project.own_code().is_some()
                                    || !project.to_build.is_empty()
                                    || !project.blocked.is_empty()
                            })
                            .map(|project| self.render_project_banner(project, cx)),
                    )
                    .children(package_banners)
                    .children(recommended.filter(|_| package_pane.is_none()))
                    .when(package_pane.is_none(), |this| {
                        this.child(render_extension_toolbar(
                            &search_input,
                            filter,
                            sort,
                            &counts,
                            narrow,
                            cx,
                        ))
                    })
                    .when(!self.model.unattributed_problems.is_empty(), |this| {
                        this.child(render_problem_banner(&self.model.unattributed_problems, cx))
                    })
                    .child(match package_pane {
                        Some(pane) => pane,
                        None => render_extension_workspace(self, selected.as_ref(), window, cx),
                    })
                    .child(render_footer(
                        self.visible.len(),
                        self.model.entries.len(),
                        narrow,
                        cx,
                    )),
            )
    }
}

fn render_page_header(cx: &mut Context<PluginManagerWindow>) -> impl IntoElement {
    v_flex()
        .w_full()
        .flex_shrink_0()
        .px_5()
        .pt_3()
        .child(
            div()
                .text_lg()
                .font_semibold()
                .text_color(cx.theme().foreground)
                .child("Extensions"),
        )
        .child(
            div()
                .pt_1()
                .pb_2()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(
                    "Every plugin, its render features and nodes, settings, editors and the \
                     contracts it provides and requires, read from what is registered.",
                ),
        )
        .border_b_1()
        .border_color(cx.theme().border)
}

fn render_extension_toolbar(
    search_input: &Entity<InputState>,
    filter: Filter,
    sort: Sort,
    counts: &[(Filter, usize)],
    narrow: bool,
    cx: &mut Context<PluginManagerWindow>,
) -> impl IntoElement {
    let buttons: Vec<AnyElement> = counts
        .iter()
        .map(|(option, count)| {
            let option = *option;
            Button::new(SharedString::from(format!("filter-{}", option.label())))
                .small()
                .ghost()
                .selected(filter == option)
                .label(format!("{} · {count}", option.label()))
                .when(option == Filter::NeedsAttention && *count > 0, |button| {
                    button.text_color(cx.theme().warning)
                })
                .on_click(cx.listener(move |this, _, _, cx| this.set_filter(option, cx)))
                .into_any_element()
        })
        .collect();
    let sort_button = Button::new("extension-sort")
        .small()
        .ghost()
        .icon(IconName::List)
        .label(match sort {
            Sort::Name => "Name",
            Sort::Contributions => "Contributions",
        })
        .tooltip("Toggle sort order")
        .on_click(cx.listener(|this, _, _, cx| this.toggle_sort(cx)));
    let search = TextInput::new(search_input).small().cleanable().prefix(
        Icon::new(IconName::Search)
            .size(tokens::ICON_BUTTON)
            .text_color(cx.theme().muted_foreground),
    );

    if narrow {
        // Search on its own row, filters wrapping below it: the drawer is too
        // narrow for one toolbar row.
        return chrome::stacked_header(cx)
            .child(div().w_full().child(search))
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_1()
                    .items_center()
                    .children(buttons)
                    .child(sort_button),
            )
            .into_any_element();
    }

    chrome::toolbar(cx)
        .child(div().w(px(300.)).child(search))
        .children(buttons)
        .child(div().flex_1())
        .child(sort_button)
        .into_any_element()
}

impl ProjectExtensions {
    /// The native code that the user allows, or not. `None`: it has none.
    pub(crate) fn own_code(&self) -> Option<String> {
        let count = self.buildable;
        let plugins = format!("{count} plugin(s) in its extensions/ folder");
        match (count > 0, self.has_native_crates) {
            (true, true) => Some(format!("{plugins} and libraries in its native/ folder")),
            (true, false) => Some(plugins),
            (false, true) => Some("libraries in its native/ folder".to_owned()),
            (false, false) => None,
        }
    }
}

impl PluginManagerWindow {
    /// Where the user allows (or stops allowing) the project's own code: it is
    /// native, so nothing builds or loads it until then.
    fn render_project_banner(
        &self,
        project: &ProjectExtensions,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // With none of its own, the banner is about its packages' plugins alone:
        // there is nothing to allow here.
        let text = project.own_code().map(|code| {
            if project.allowed {
                format!(
                    "This project has {code}. You allowed them on this machine, so its game runs \
                     with them."
                )
            } else {
                format!(
                    "This project has {code}. They are native code that runs with your rights when \
                     the game is built or played. Allow them only if you trust this project."
                )
            }
        });
        let button = if project.allowed {
            Button::new("revoke-project-plugins")
                .small()
                .ghost()
                .label("Stop allowing")
                .on_click(cx.listener(handlers::on_revoke_project_plugins))
        } else {
            Button::new("allow-project-plugins")
                .small()
                .primary()
                .label("Allow this project's code")
                .on_click(cx.listener(handlers::on_allow_project_plugins))
        };
        let build = (!project.to_build.is_empty()).then(|| {
            h_flex()
                .w_full()
                .gap_3()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(cx.theme().foreground)
                        .child(format!(
                            "Not built for the editor yet: {}. Building edits the engine \
                         checkout's Cargo.toml and Cargo.lock for the duration and puts them \
                         back; do not build the checkout with Cargo meanwhile.",
                            project.to_build.join(", ")
                        )),
                )
                .child(
                    Button::new("build-project-plugins")
                        .small()
                        .primary()
                        .label("Build for the editor")
                        .on_click(cx.listener(handlers::on_build_project_plugins)),
                )
        });
        v_flex()
            .w_full()
            .flex_shrink_0()
            .px_4()
            .py_2()
            .gap_1()
            .when(text.is_some() && !project.allowed, |this| {
                this.bg(cx.theme().warning.opacity(0.1))
            })
            .border_b_1()
            .border_color(cx.theme().border)
            .children(text.map(|text| {
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(cx.theme().foreground)
                            .child(text),
                    )
                    .child(button)
            }))
            .children(project.blocked.iter().enumerate().map(|(n, blocked)| {
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(warning_line(blocked.message.clone(), cx)),
                    )
                    .children(blocked.license.clone().map(|request| {
                        Button::new(("blocked-license", n))
                            .small()
                            .primary()
                            .label(format!("Read the license of {}", request.external.name))
                            .on_click(move |_, _, cx| {
                                LicenseWindow::open(request.clone(), cx);
                            })
                    }))
                    .children(
                        blocked.review.as_ref().map(|package| {
                            self.review_code_button(("blocked-review", n), package, cx)
                        }),
                    )
            }))
            .children(build)
            .children(
                project
                    .error
                    .as_ref()
                    .map(|error| warning_line(error.clone(), cx)),
            )
            .into_any_element()
    }
}

/// Problems that name no entry (a registration from an unknown origin).
fn render_problem_banner(
    problems: &[String],
    cx: &mut Context<PluginManagerWindow>,
) -> impl IntoElement {
    v_flex()
        .w_full()
        .flex_shrink_0()
        .px_4()
        .py_2()
        .gap_1()
        .bg(cx.theme().warning.opacity(0.1))
        .border_b_1()
        .border_color(cx.theme().border)
        .children(problems.iter().map(|problem| {
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size(tokens::ICON_ROW)
                        .text_color(cx.theme().warning),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().foreground)
                        .child(problem.clone()),
                )
        }))
}

fn render_extension_workspace(
    this: &mut PluginManagerWindow,
    selected: Option<&Entry>,
    window: &mut Window,
    cx: &mut Context<PluginManagerWindow>,
) -> AnyElement {
    if this.narrow {
        return render_narrow_workspace(this, selected, window, cx);
    }

    let details = this.render_details(window, cx);

    h_flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .child(
            v_flex()
                .w(px(360.))
                .flex_shrink_0()
                .h_full()
                .overflow_hidden()
                .border_r_1()
                .border_color(cx.theme().border)
                .child(render_list_pane(this, cx)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .when(selected.is_some(), |this| this.child(details))
                .when(selected.is_none(), |this| {
                    this.child(render_empty_state(cx))
                }),
        )
        .into_any_element()
}

/// The narrow layout: one pane at a time. The list fills the width; clicking
/// an entry navigates to its details behind a back bar, instead of the
/// side-by-side panes of the wide layout.
fn render_narrow_workspace(
    this: &mut PluginManagerWindow,
    selected: Option<&Entry>,
    window: &mut Window,
    cx: &mut Context<PluginManagerWindow>,
) -> AnyElement {
    if this.detail_open && selected.is_some() {
        let details = this.render_details(window, cx);
        return v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(
                h_flex()
                    // gpui dispatches clicks only to elements with an id.
                    .id("extensions-narrow-back")
                    .w_full()
                    .h(px(36.))
                    .flex_shrink_0()
                    .px_2()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(cx.theme().border.opacity(0.7))
                    .cursor_pointer()
                    .hover(|style| style.bg(cx.theme().secondary.opacity(0.4)))
                    .on_click(cx.listener(handlers::on_close_detail))
                    .child(
                        Icon::new(IconName::ChevronLeft)
                            .size(tokens::ICON_BAR)
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(cx.theme().muted_foreground)
                            .child("All extensions"),
                    ),
            )
            .child(details)
            .into_any_element();
    }

    v_flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .child(render_list_pane(this, cx))
        .into_any_element()
}

/// The extensions list: its header row and the list (or the empty search
/// state). Shared by both layouts.
fn render_list_pane(
    this: &PluginManagerWindow,
    cx: &mut Context<PluginManagerWindow>,
) -> AnyElement {
    let total_count = this.model.entries.len();
    let visible_count = this.visible.len();
    v_flex()
        .w_full()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .child(
            chrome::header(cx)
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(cx.theme().muted_foreground)
                        .child("EXTENSIONS"),
                )
                .child(
                    div()
                        .text_xs()
                        .font_family(tokens::MONO)
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{visible_count} / {total_count}")),
                ),
        )
        .child(if visible_count == 0 {
            chrome::empty_state(
                IconName::Search,
                "No extensions match",
                "Try another word or filter.",
                cx,
            )
            .into_any_element()
        } else {
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(
                    list(
                        this.list.clone(),
                        cx.processor(|this, ix: usize, _window, cx| this.render_list_row(ix, cx)),
                    )
                    .size_full(),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .w(px(12.))
                        .child(ui::scroll::Scrollbar::vertical(
                            &this.list_scrollbar,
                            &this.list,
                        )),
                )
                .into_any_element()
        })
        .into_any_element()
}

impl PluginManagerWindow {
    fn render_list_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        match self.rows.get(ix).copied() {
            Some(ListRow::Section(section, count)) => {
                let icon = if self.closed.contains(&section) {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                };
                h_flex()
                    .id(SharedString::from(section.label()))
                    .w_full()
                    .px_2()
                    .py_1()
                    .gap_1()
                    .items_center()
                    .cursor_pointer()
                    .text_xs()
                    .font_semibold()
                    .text_color(cx.theme().muted_foreground)
                    .hover(|style| style.bg(cx.theme().secondary.opacity(0.4)))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_section(section, cx)))
                    .child(Icon::new(icon).size(tokens::ICON_ROW))
                    .child(format!("{} \u{b7} {count}", section.label()))
                    .into_any_element()
            }
            Some(ListRow::Entry(index)) => match self.model.entries.get(index) {
                Some(entry) => {
                    let is_selected = self.selected.as_ref() == Some(&entry.id);
                    div()
                        .w_full()
                        .h(px(76.))
                        .px_2()
                        .child(render_plugin_item(entry, is_selected, cx))
                        .into_any_element()
                }
                None => div().into_any_element(),
            },
            None => div().into_any_element(),
        }
    }
}

fn render_footer(
    visible_count: usize,
    total: usize,
    narrow: bool,
    cx: &mut Context<PluginManagerWindow>,
) -> impl IntoElement {
    let mut footer = chrome::status_bar(cx)
        .justify_between()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(format!(
            "{visible_count} of {total} shown · a project enables plugins in its Pulsar.toml"
        ));
    if !narrow {
        footer = footer.child("Plugin libraries stay loaded until the editor restarts");
    }
    footer
}

#[window_manager::register_window]
impl window_manager::PulsarWindow for PluginManagerWindow {
    type Params = ();

    fn window_name() -> &'static str {
        "PluginManagerWindow"
    }

    fn window_options(_: &()) -> gpui::WindowOptions {
        gpui::WindowOptions {
            // Narrower, the title row pushes the window's own buttons out.
            window_min_size: Some(gpui::size(px(800.), px(400.))),
            ..window_manager::default_window_options(1140.0, 800.0)
        }
    }

    fn build(_: (), window: &mut gpui::Window, cx: &mut gpui::App) -> gpui::Entity<Self> {
        cx.new(|cx| PluginManagerWindow::new_global(window, cx))
    }
}
