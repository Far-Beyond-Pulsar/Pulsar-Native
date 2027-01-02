//! The settings screen: a searchable navigation tree on the left (a
//! virtualized `uniform_list`, up to three levels deep) and the selected
//! page on the right (a measured `list`, so rows of any height never overlap
//! and a section jump lands exactly on its heading).

mod background;
mod content;
mod disk_usage;
mod fields;
mod game;
mod multiuser;
mod save_bar;
mod sidebar;
mod temp_files;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{
    div, prelude::FluentBuilder as _, px, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ListAlignment, ListState, ParentElement as _, Render,
    SharedString, Styled, Subscription, Task, UniformListScrollHandle, Window,
};
use ui::{
    confirm::{ConfirmHost, Confirmation},
    h_flex,
    input::{InputEvent, InputState},
    scroll::ScrollbarState,
    v_flex, ActiveTheme as _,
};
use ui_common::in_task::InTask as _;

use crate::utils::model::{self, ContentRow, Page, SettingId, TreeRow, WindowKind, PLUGINS_FOLDER};
use crate::utils::store;

pub use fields::FieldState;
pub use save_bar::render_save_bar;

/// The width of the navigation tree.
const SIDEBAR_WIDTH: f32 = 280.0;

pub struct SettingsScreen {
    temp_files: temp_files::TempFiles,
    disk_usage: disk_usage::DiskUsage,
    /// The window's one question at a time.
    pub(crate) confirm: ConfirmHost,
    pub(crate) ai_connections: Option<gpui::AnyView>,
    pub(crate) kind: WindowKind,
    pub(crate) project_path: Option<PathBuf>,
    pub(crate) focus_handle: FocusHandle,

    pub(crate) search: Entity<InputState>,
    /// The search text, lowercased.
    pub(crate) query: String,
    clear_search_on_render: bool,
    /// Only the settings that differ from their default are shown.
    pub(crate) changed_only: bool,

    /// Every page, as registered.
    pub(crate) all_pages: Vec<Page>,
    /// The pages the search and `changed_only` keep (all of them with neither).
    pub(crate) pages: Vec<Page>,
    /// The plugin set the pages were built for (`pulsar_plugins::generation`).
    pub(crate) plugin_generation: u64,

    /// Open tree rows, by id.
    pub(crate) expanded: BTreeSet<String>,
    /// The pages whose advanced sections were opened, by id.
    pub(crate) advanced_open: BTreeSet<String>,
    pub(crate) tree: Vec<TreeRow>,
    pub(crate) tree_scroll: UniformListScrollHandle,
    pub(crate) tree_scrollbar: ScrollbarState,

    /// The page shown, by id (it survives a rebuild or a search).
    pub(crate) selected_page: Option<String>,
    /// The tab chosen on that page, by label; its first one until then.
    pub(crate) selected_tab: Option<String>,
    /// The section the content is scrolled to (highlighted in the tree).
    pub(crate) selected_section: Option<usize>,
    pub(crate) rows: Vec<ContentRow>,
    /// The content row of each section heading.
    pub(crate) headings: Vec<usize>,
    pub(crate) content: ListState,
    pub(crate) content_scrollbar: ScrollbarState,
    /// A section heading to scroll to once the new page has been laid out.
    pub(crate) pending_jump: Option<usize>,

    /// The editor state of text, number and color fields, by setting.
    pub(crate) fields: HashMap<SettingId, FieldState>,
    /// The numbers typed and not written yet.
    pub(crate) typed_numbers: HashMap<SettingId, fields::TypedNumber>,
    /// The texts and colors chosen and not written yet.
    pub(crate) waiting: HashMap<SettingId, fields::Waiting>,
    /// The sliders moved since their value was last written.
    pub(crate) moved_sliders: HashSet<SettingId>,
    /// The Game page's keys of the project file (the project window with a
    /// project open).
    pub(crate) game: Option<crate::utils::game::GameSettings>,
    /// The Multi user page's per-copy choices.
    pub(crate) multiuser: Option<crate::utils::multiuser::MultiUserSettings>,
    /// The Game page's asset pickers, by key.
    pub(crate) game_pickers: HashMap<String, game::GamePicker>,
    /// Where a new Always Include entry is typed.
    pub(crate) always_include: Option<game::EntryInput>,
    /// The classes the game instance picker offers.
    pub(crate) instance_classes: Vec<String>,
    /// The `default_map` setting `game` was last probed for.
    probed_map: Option<String>,
    /// The first read of the project; `game` and `multiuser` come with it.
    reading: Option<Task<()>>,
    /// A later look at what the project holds; a newer one replaces it.
    _probing: Option<Task<()>>,

    pub(crate) has_pending_changes: bool,
    /// Counts written settings, so a save knows of those made while it ran.
    pub(crate) edits: u64,
    /// What each unsaved write changed, oldest first.
    pub(crate) unsaved: Vec<store::Before>,
    /// A changed setting applies only after the editor restarts.
    pub(crate) restart_required: bool,
    /// A renderer is still rebuilding for a changed setting, and what notices.
    rebuilding: bool,
    /// `pulsar_settings::overrides::generation()` the notes were drawn at.
    overrides_generation: u64,
    _rebuild_watch: Option<ui_common::ui_tick::UiTick>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsScreen {
    pub fn new(
        kind: WindowKind,
        project_path: Option<PathBuf>,
        initial_page: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if kind == WindowKind::Editor {
            // The enabled plugins' editor settings, also where no project has
            // been opened.
            engine_state::settings::GlobalSettings::new().sync_plugin_settings();
            use ui_common::code_background::{entity_for, Target};
            for target in [Target::Code, Target::Blueprint] {
                let background = entity_for(target, cx);
                cx.observe(&background, |_, _, cx| cx.notify()).detach();
            }
        }
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings"));
        let search_subscription = cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let query = input.read(cx).value().trim().to_lowercase();
                crate::handlers::set_query(this, query);
                cx.notify();
            }
        });

        let content = ListState::new(0, ListAlignment::Top, px(600.0)).measure_all();
        let weak = cx.entity().downgrade();
        content.set_scroll_handler(move |event, _, cx| {
            let first = event.visible_range.start;
            let _ = weak.update(cx, |this, cx| {
                if crate::handlers::follow_scroll(this, first) {
                    cx.notify();
                }
            });
        });

        let mut expanded = BTreeSet::new();
        expanded.insert(PLUGINS_FOLDER.to_string());

        // Only a project's settings rebuild a renderer.
        let rebuild_watch = (kind == WindowKind::Project).then(|| {
            ui_common::ui_tick::every(std::time::Duration::from_millis(300), cx, |this, cx| {
                let now = pulsar_settings::project::rendering::rebuilding();
                let overrides = pulsar_settings::overrides::generation();
                let rebuilt = std::mem::replace(&mut this.rebuilding, now) != now;
                let overridden =
                    std::mem::replace(&mut this.overrides_generation, overrides) != overrides;
                if rebuilt || overridden {
                    cx.notify();
                }
            })
        });

        // Files may have come and gone while another window had the focus.
        let activation = cx.observe_window_activation(window, |this: &mut Self, window, cx| {
            if window.is_window_active() {
                this.refresh_project_reads(cx);
            }
        });
        let mut this = Self {
            ai_connections: None,
            temp_files: Default::default(),
            disk_usage: Default::default(),
            confirm: ConfirmHost::new(cx),
            kind,
            project_path,
            game: None,
            multiuser: None,
            game_pickers: HashMap::new(),
            always_include: None,
            instance_classes: Vec::new(),
            probed_map: crate::utils::game::default_map(),
            reading: None,
            _probing: None,
            focus_handle: cx.focus_handle(),
            search,
            query: String::new(),
            clear_search_on_render: false,
            changed_only: false,
            all_pages: Vec::new(),
            pages: Vec::new(),
            plugin_generation: pulsar_plugins::generation(),
            expanded,
            advanced_open: BTreeSet::new(),
            tree: Vec::new(),
            tree_scroll: UniformListScrollHandle::new(),
            tree_scrollbar: ScrollbarState::default(),
            selected_page: None,
            selected_tab: None,
            selected_section: None,
            rows: Vec::new(),
            headings: Vec::new(),
            content,
            content_scrollbar: ScrollbarState::default(),
            pending_jump: None,
            fields: HashMap::new(),
            typed_numbers: HashMap::new(),
            waiting: HashMap::new(),
            moved_sliders: HashSet::new(),
            has_pending_changes: false,
            edits: 0,
            unsaved: Vec::new(),
            restart_required: false,
            rebuilding: false,
            overrides_generation: pulsar_settings::overrides::generation(),
            _rebuild_watch: rebuild_watch,
            _subscriptions: vec![search_subscription, activation],
        };
        crate::handlers::rebuild(&mut this);
        if let Some(page) = initial_page.as_deref() {
            crate::handlers::select_page_titled(&mut this, page);
        }
        this.read_project(initial_page, cx);
        this
    }

    /// Read what the Game and Multi user pages show, in a task.
    /// `wanted_page` may be one that only exists once that is in.
    fn read_project(&mut self, wanted_page: Option<String>, cx: &mut Context<Self>) {
        if self.kind != WindowKind::Project {
            return;
        }
        let Some(root) = self.project_path.clone() else {
            return;
        };
        let shown = self.selected_page.clone();
        self.reading = Some(cx.in_task(
            TaskDescription::new(
                "Read the project's settings",
                "Project settings",
                TaskDuration::Short,
            ),
            move |task| {
                use crate::utils::{game, multiuser};
                task.set_phase("Reading the project file");
                let settings = game::GameSettings::load(&root);
                let copy = multiuser::MultiUserSettings::load(&root);
                task.set_phase("Listing game instance classes");
                (settings, copy, game::game_instance_classes(&root))
            },
            move |this, (settings, copy, classes), cx| {
                this.reading = None;
                this.game = Some(settings);
                this.multiuser = Some(copy);
                this.instance_classes = classes;
                crate::handlers::rebuild(this);
                // Unless another page was chosen meanwhile.
                if let Some(page) = wanted_page.filter(|_| this.selected_page == shown) {
                    crate::handlers::select_page_titled(this, &page);
                }
                cx.notify();
            },
        ));
    }

    /// Look again for what the project holds. Edits stay.
    fn refresh_project_reads(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = self.game.as_ref() else {
            return;
        };
        let root = settings.root().to_path_buf();
        let map = self.probed_map.clone();
        self._probing = Some(cx.in_task(
            TaskDescription::new(
                "Look for the project's levels",
                "Project settings",
                TaskDuration::Short,
            ),
            move |_| {
                use crate::utils::game;
                let found = game::GameSettings::probe(&root, map.as_deref());
                (found, game::game_instance_classes(&root))
            },
            |this, (found, classes), cx| {
                if let Some(settings) = this.game.as_mut() {
                    settings.set_found(found);
                }
                if classes != this.instance_classes {
                    this.instance_classes = classes;
                    this.game_pickers.remove(crate::utils::game::GAME_INSTANCE);
                }
                cx.notify();
            },
        ));
    }

    /// What a Game page row says while it has nothing to show.
    pub(crate) fn no_project(&self) -> &'static str {
        if self.reading.is_some() {
            "Reading the project\u{2026}"
        } else {
            "No project is open"
        }
    }

    /// The project directory this window edits, if any.
    pub fn project_path(&self) -> Option<&Path> {
        self.project_path.as_deref()
    }

    pub fn kind(&self) -> WindowKind {
        self.kind
    }

    /// Whether the window may close now. With unsaved changes it may not: it
    /// asks, and on yes puts the settings back and closes the window. `name`
    /// is the window's, as the question says it.
    pub(crate) fn may_close(
        &mut self,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.finish_typing(window, cx);
        if !self.has_pending_changes {
            return true;
        }
        self.confirm.ask(
            Confirmation::discard_unsaved(&[name]),
            window,
            cx,
            |screen, window, cx| {
                screen.discard_changes(cx);
                ui_common::close_hooks::close_window_now(window, cx);
            },
        );
        cx.notify();
        false
    }

    /// Keep what a write changed, for discarding.
    pub(crate) fn remember(&mut self, before: store::Before) {
        // Typing writes one setting over and over; its first value is enough.
        if self.unsaved.last().map(store::Before::id) != Some(before.id()) {
            self.unsaved.push(before);
        }
    }

    /// Whether the person has a change of this setting that is not saved yet.
    pub(crate) fn has_unsaved(&self, id: &SettingId) -> bool {
        self.unsaved.iter().any(|before| before.changed(id))
            || self.waiting.contains_key(id)
            || self.typed_numbers.contains_key(id)
    }

    /// A tool set and saved this setting: its field is built again.
    pub(crate) fn changed_elsewhere(&mut self, id: &SettingId, cx: &mut Context<Self>) {
        self.fields.remove(id);
        cx.notify();
    }

    /// Put back every setting changed since the last save.
    fn discard_changes(&mut self, cx: &mut Context<Self>) {
        for before in std::mem::take(&mut self.unsaved).into_iter().rev() {
            before.restore();
            crate::handlers::applied(before.id(), cx);
        }
        self.has_pending_changes = false;
        self.restart_required = false;
        self.fields.clear();
        self.forget_typing();
    }

    /// Show the page titled `title` (a plugin's name), opening its folder.
    pub fn show_page(&mut self, title: &str, cx: &mut Context<Self>) {
        if !self
            .pages
            .iter()
            .any(|page| page.title.eq_ignore_ascii_case(title))
            && self.is_narrowed()
        {
            self.clear_search_on_render = true;
            crate::handlers::set_query(self, String::new());
            crate::handlers::set_changed_only(self, false);
        }
        crate::handlers::select_page_titled(self, title);
        cx.notify();
    }

    /// Whether the pages show only some of their settings.
    pub(crate) fn is_narrowed(&self) -> bool {
        self.changed_only || !self.query.is_empty()
    }

    /// The selected page among the shown pages.
    pub(crate) fn current_page(&self) -> Option<(usize, &Page)> {
        let id = self.selected_page.as_deref()?;
        self.pages
            .iter()
            .enumerate()
            .find(|(_, page)| page.id == id)
    }
}

impl Focusable for SettingsScreen {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.confirm
            .focus_handle(cx)
            .unwrap_or_else(|| self.focus_handle.clone())
    }
}

impl Render for SettingsScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.clear_search_on_render) {
            self.search
                .update(cx, |input, cx| input.set_value_silent("", window, cx));
        }
        // Chosen, put back or discarded since: is that level there?
        let default_map = crate::utils::game::default_map();
        if default_map != self.probed_map {
            self.probed_map = default_map;
            self.refresh_project_reads(cx);
        }
        // A plugin enabled or disabled since: its pages come and go.
        if pulsar_plugins::generation() != self.plugin_generation {
            crate::handlers::rebuild(self);
        }
        // A section jump onto a page that was just laid out (its row heights
        // are known now, so the jump lands on the heading).
        if let Some(row) = self.pending_jump.take() {
            let content = self.content.clone();
            window.on_next_frame(move |_, _| {
                content.scroll_to(gpui::ListOffset {
                    item_ix: row,
                    offset_in_item: px(0.0),
                });
            });
        }

        let theme = cx.theme().clone();
        let screen = v_flex()
            .size_full()
            .track_focus(&self.focus_handle)
            .bg(theme.background)
            .when(self.has_pending_changes, |this| {
                this.child(render_save_bar(self.restart_required, cx))
            })
            .when(self.rebuilding, |this| {
                this.child(save_bar::render_rebuilding(cx))
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .w(px(SIDEBAR_WIDTH))
                            .flex_shrink_0()
                            .h_full()
                            .child(self.render_sidebar(cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.render_content(window, cx)),
                    ),
            );
        self.confirm.wrap(screen)
    }
}

/// The empty state shown in place of a list.
pub(crate) fn empty_note(text: &'static str, cx: &Context<SettingsScreen>) -> impl IntoElement {
    div()
        .p_6()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

impl SettingsScreen {
    /// The pages the window shows, rebuilt from the settings database.
    pub(crate) fn build_pages(&self) -> Vec<Page> {
        let mut pages = model::build_pages(self.kind);
        if let Some(copy) = self.multiuser.as_ref() {
            // After the Game page.
            pages.insert(
                1.min(pages.len()),
                model::multiuser_page(copy.is_participant()),
            );
        }
        pages
    }
}

#[cfg(test)]
mod close_tests {
    use gpui::TestAppContext;
    use ui::confirm::ConfirmHost;
    use ui::ContextModal as _;

    use super::*;
    use crate::utils::model::SettingId;

    /// Held by a test that changes settings: they are the process's, and tests
    /// run beside each other.
    fn settings_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// An editor setting that is a switch.
    fn a_switch(screen: &SettingsScreen) -> (SettingId, bool) {
        screen
            .all_pages
            .iter()
            .flat_map(|page| &page.sections)
            .flat_map(|section| &section.settings)
            .find_map(|info| {
                let engine_state::ConfigValue::Bool(on) = info.current_value else {
                    return None;
                };
                (!info.read_only).then(|| {
                    (
                        SettingId {
                            namespace: info.namespace.clone(),
                            owner: info.owner.clone(),
                            key: info.key.clone(),
                        },
                        on,
                    )
                })
            })
            .expect("an editor switch")
    }

    #[gpui::test]
    fn a_project_window_reads_the_project_in_a_task(cx: &mut TestAppContext) {
        let _settings = settings_lock();
        // A worker thread reads it.
        cx.executor().allow_parking();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        engine_state::register_default_settings();
        let project = tempfile::tempdir().unwrap();
        let root = project.path().to_path_buf();
        let mut screen = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let page = Some("Multi user".to_owned());
                SettingsScreen::new(WindowKind::Project, Some(root), page, window, cx)
            });
            assert!(view.read(cx).game.is_none(), "nothing was read here");
            screen = Some(view.clone());
            ui::Root::new(view.into(), window, cx)
        });
        let screen = screen.expect("the window was built");
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while screen.read_with(cx, |screen, _| screen.reading.is_some()) {
            assert!(
                std::time::Instant::now() < give_up,
                "the project is not read"
            );
            std::thread::sleep(std::time::Duration::from_millis(4));
            cx.run_until_parked();
        }
        screen.read_with(cx, |screen, _| {
            assert!(screen.game.is_some() && screen.multiuser.is_some());
            let selected = screen.selected_page.as_deref();
            assert_eq!(selected, Some("project:multiuser"), "the page asked for");
        });
    }

    /// "Changed from default" finds the one setting that is not at its default,
    /// keeps it in view after its reset, and lists nothing the next time.
    #[gpui::test]
    fn changed_only_lists_what_differs_from_its_default(cx: &mut TestAppContext) {
        let _settings = settings_lock();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        engine_state::register_default_settings();
        let mut screen = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| SettingsScreen::new(WindowKind::Editor, None, None, window, cx));
            screen = Some(view.clone());
            ui::Root::new(view.into(), window, cx)
        });
        let screen = screen.expect("the window was built");
        let shows = |screen: &SettingsScreen, id: &SettingId| {
            screen
                .pages
                .iter()
                .flat_map(|page| &page.sections)
                .flat_map(|section| &section.settings)
                .any(|info| SettingId::of(info) == *id)
        };
        screen.update_in(cx, |screen, _, cx| {
            let (id, _) = a_switch(screen);
            crate::handlers::reset_setting(screen, &id, false, cx);
            crate::handlers::set_changed_only(screen, true);
            assert!(!shows(screen, &id));
            crate::handlers::set_changed_only(screen, false);

            let Some(engine_state::ConfigValue::Bool(default)) = store::default_of(&id) else {
                panic!("a switch");
            };
            fields::commit(
                screen,
                &id,
                engine_state::ConfigValue::Bool(!default),
                false,
                cx,
            );
            crate::handlers::set_changed_only(screen, true);
            assert!(shows(screen, &id));

            crate::handlers::reset_setting(screen, &id, false, cx);
            assert!(shows(screen, &id), "the reset is seen");
            assert!(!crate::handlers::is_changed(screen, &id));
            crate::handlers::set_changed_only(screen, false);
            crate::handlers::set_changed_only(screen, true);
            assert!(!shows(screen, &id));
        });
    }

    /// Only a change to a setting that takes effect at the next start asks for
    /// a restart, and the request lasts until the change is saved.
    #[gpui::test]
    fn a_setting_read_at_start_asks_for_a_restart_once_saved(cx: &mut TestAppContext) {
        let _settings = settings_lock();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        engine_state::register_default_settings();
        let mut screen = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| SettingsScreen::new(WindowKind::Editor, None, None, window, cx));
            screen = Some(view.clone());
            ui::Root::new(view.into(), window, cx)
        });
        let screen = screen.expect("the window was built");
        let switch = |screen: &SettingsScreen, at_start: bool| {
            screen
                .all_pages
                .iter()
                .flat_map(|page| &page.sections)
                .flat_map(|section| &section.settings)
                .filter(|info| info.requires_restart() == at_start)
                .find_map(|info| {
                    let engine_state::ConfigValue::Bool(on) = info.default_value else {
                        return None;
                    };
                    Some((SettingId::of(info), on, info.requires_restart()))
                })
                .expect("a switch of each kind")
        };
        screen.update_in(cx, |screen, window, cx| {
            let flip = |screen: &mut SettingsScreen, at_start, cx: &mut Context<_>| {
                let (id, on, restart) = switch(screen, at_start);
                let value = engine_state::ConfigValue::Bool(!on);
                fields::commit(screen, &id, value, restart, cx);
                id
            };
            let now = flip(screen, false, cx);
            assert!(!screen.restart_required, "{now:?} applies at once");
            let later = flip(screen, true, cx);
            assert!(screen.restart_required, "{later:?} is read at start");

            let edits = screen.edits;
            crate::handlers::settings_saved(screen, edits, vec!["disk full".into()], window, cx);
            assert!(screen.restart_required && screen.has_pending_changes);
            crate::handlers::settings_saved(screen, edits, Vec::new(), window, cx);
            assert!(!screen.restart_required && !screen.has_pending_changes);

            crate::handlers::reset_setting(screen, &later, true, cx);
            assert!(screen.restart_required, "putting it back asks too");
            crate::handlers::reset_setting(screen, &now, false, cx);
            // The notices of the saves.
            window.clear_notifications(cx);
        });
        // They close and are let go of.
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(30));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
    }

    /// "Reset all" changes nothing until its question is answered with yes, and
    /// then resets every setting in the list.
    #[gpui::test]
    fn reset_all_asks_first(cx: &mut TestAppContext) {
        let _settings = settings_lock();
        use crate::handlers;
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        engine_state::register_default_settings();
        let mut screen = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| SettingsScreen::new(WindowKind::Editor, None, None, window, cx));
            screen = Some(view.clone());
            ui::Root::new(view.into(), window, cx)
        });
        let screen = screen.expect("the window was built");
        let changed = |screen: &SettingsScreen, ids: &[SettingId]| {
            ids.iter()
                .filter(|id| handlers::is_changed(screen, id))
                .count()
        };

        let ids = screen.update_in(cx, |screen, _, cx| {
            let ids: Vec<SettingId> = screen
                .all_pages
                .iter()
                .flat_map(|page| &page.sections)
                .flat_map(|section| &section.settings)
                .filter(|info| matches!(info.default_value, engine_state::ConfigValue::Bool(_)))
                .map(SettingId::of)
                .take(2)
                .collect();
            for id in &ids {
                let Some(engine_state::ConfigValue::Bool(default)) = store::default_of(id) else {
                    panic!("a switch");
                };
                let value = engine_state::ConfigValue::Bool(!default);
                fields::commit(screen, id, value, false, cx);
            }
            assert!(!handlers::can_reset_all(screen), "only in the list");
            handlers::set_changed_only(screen, true);
            assert!(handlers::can_reset_all(screen));
            ids
        });
        assert_eq!(ids.len(), 2);

        for (answer, left) in [("escape", 2), ("enter", 0)] {
            screen.update_in(cx, |screen, window, cx| {
                handlers::reset_all(screen, window, cx);
                assert!(screen.confirm.is_open(cx));
                assert_eq!(changed(screen, &ids), 2, "asking changes nothing");
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
            cx.simulate_keystrokes(answer);
            screen.update_in(cx, |screen, _, cx| {
                assert!(!screen.confirm.is_open(cx));
                assert_eq!(changed(screen, &ids), left, "after {answer}");
                assert_eq!(handlers::can_reset_all(screen), left > 0);
            });
        }
    }

    /// A number is written once the typing pauses, and one out of range only
    /// when it is finished: `3` may be the start of `32`.
    #[gpui::test]
    fn a_number_is_not_changed_while_it_is_typed(cx: &mut TestAppContext) {
        use engine_state::{ConfigValue, FieldType};
        use std::time::Duration;
        let _settings = settings_lock();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        engine_state::register_default_settings();
        let mut screen = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| SettingsScreen::new(WindowKind::Editor, None, None, window, cx));
            screen = Some(view.clone());
            ui::Root::new(view.into(), window, cx)
        });
        let screen = screen.expect("the window was built");
        let (id, like) = screen.update(cx, |screen, _| {
            let mut settings = screen
                .all_pages
                .iter()
                .flat_map(|page| &page.sections)
                .flat_map(|section| &section.settings);
            settings
                .find_map(|info| {
                    let (min, max) = match info.field_type {
                        Some(FieldType::NumberInput { min, max, .. }) => (min?, max?),
                        Some(FieldType::Slider { min, max, .. }) => (min, max),
                        _ => return None,
                    };
                    let whole = matches!(info.default_value, ConfigValue::Int(_));
                    (whole && min <= 16.0 && max >= 64.0)
                        .then(|| (SettingId::of(info), info.default_value.clone()))
                })
                .expect("a whole number that takes 16 to 64")
        });
        store::write(&id, ConfigValue::Int(40)).unwrap();
        let input = screen.update_in(cx, |screen, window, cx| {
            screen.number_state(&id, &like, 16.0, 64.0, 1.0, false, window, cx)
        });
        let types = |text: &str, cx: &mut gpui::VisualTestContext| {
            input.update_in(cx, |input, window, cx| {
                input.set_value(text.to_owned(), window, cx);
            });
            cx.run_until_parked();
        };
        let pauses = |cx: &mut gpui::VisualTestContext| {
            cx.executor().advance_clock(Duration::from_millis(600));
            cx.run_until_parked();
        };
        let state = |cx: &mut gpui::VisualTestContext| {
            let edits = screen.read_with(cx, |screen, _| screen.edits);
            let shown = input.read_with(cx, |input, _| input.value().to_string());
            let Some(ConfigValue::Int(held)) = store::read(&id) else {
                panic!("a whole number");
            };
            (shown, held, edits)
        };
        let enter = |cx: &mut gpui::VisualTestContext| {
            input.update(cx, |_, cx| {
                cx.emit(InputEvent::PressEnter { secondary: false });
            });
            cx.run_until_parked();
        };

        types("3", cx);
        assert_eq!(state(cx), ("3".into(), 40, 0));
        types("32", cx);
        assert_eq!(state(cx), ("32".into(), 40, 0));
        pauses(cx);
        assert_eq!(state(cx), ("32".into(), 32, 1), "written once");
        enter(cx);
        assert_eq!(state(cx), ("32".into(), 32, 1));

        // Out of range: a pause leaves it, and the end of the typing does not.
        types("3", cx);
        pauses(cx);
        assert_eq!(state(cx), ("3".into(), 32, 1));
        enter(cx);
        assert_eq!(state(cx), ("16".into(), 16, 2));
        types("900", cx);
        input.update(cx, |_, cx| cx.emit(InputEvent::Blur));
        cx.run_until_parked();
        assert_eq!(state(cx), ("64".into(), 64, 3));

        // No number: the setting stays, and shows again.
        types("", cx);
        pauses(cx);
        enter(cx);
        assert_eq!(state(cx), ("64".into(), 64, 3));

        // Closing right after the last key asks about it.
        types("20", cx);
        screen.update_in(cx, |screen, window, cx| {
            assert_eq!(screen.edits, 3);
            assert!(!screen.may_close("Editor Settings".into(), window, cx));
            assert_eq!(screen.edits, 4);
            screen.discard_changes(cx);
        });
        assert_eq!(store::read(&id), Some(ConfigValue::Int(40)));
        store::reset(&id).unwrap();
    }

    /// A text is written once, when the typing pauses, and a color once in each
    /// pause of a drag, the last one always.
    #[gpui::test]
    fn a_text_and_a_color_are_not_written_on_every_change(cx: &mut TestAppContext) {
        use engine_state::{Color, ConfigValue};
        use std::time::Duration;
        let _settings = settings_lock();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        engine_state::register_default_settings();
        let mut screen = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| SettingsScreen::new(WindowKind::Editor, None, None, window, cx));
            screen = Some(view.clone());
            ui::Root::new(view.into(), window, cx)
        });
        let screen = screen.expect("the window was built");
        let (id, like) = screen.update(cx, |screen, _| {
            let mut settings = screen
                .all_pages
                .iter()
                .flat_map(|page| &page.sections)
                .flat_map(|section| &section.settings);
            settings
                .find(|info| {
                    matches!(info.default_value, ConfigValue::String(_))
                        && matches!(
                            info.field_type,
                            Some(engine_state::FieldType::TextInput { .. })
                        )
                })
                .map(|info| (SettingId::of(info), info.default_value.clone()))
                .expect("a text setting")
        });
        let input = screen.update_in(cx, |screen, window, cx| {
            screen.text_state(&id, &like, None, false, false, window, cx)
        });
        let types = |text: &str, cx: &mut gpui::VisualTestContext| {
            input.update_in(cx, |input, window, cx| {
                input.set_value(text.to_owned(), window, cx);
            });
            cx.run_until_parked();
        };
        let waits = |milliseconds: u64, cx: &mut gpui::VisualTestContext| {
            cx.executor()
                .advance_clock(Duration::from_millis(milliseconds));
            cx.run_until_parked();
        };
        let edits = |cx: &mut gpui::VisualTestContext| screen.read_with(cx, |s, _| s.edits);
        let held = || store::read(&id);
        let text = |text: &str| Some(ConfigValue::String(text.into()));

        let name = "Fira Code";
        for end in 1..=name.len() {
            types(&name[..end], cx);
            waits(100, cx);
        }
        assert_eq!(edits(cx), 0, "still typing");
        waits(300, cx);
        assert_eq!((edits(cx), held()), (1, text(name)));

        // Leaving the field writes at once, and nothing is written after it.
        types("Mono", cx);
        input.update(cx, |_, cx| cx.emit(InputEvent::Blur));
        cx.run_until_parked();
        assert_eq!((edits(cx), held()), (2, text("Mono")));
        waits(400, cx);
        assert_eq!(edits(cx), 2);

        // Typed and taken back within the pause.
        types("Mon", cx);
        types("Mono", cx);
        waits(400, cx);
        assert_eq!(edits(cx), 2);

        // Closing right after the last key writes it, asks, and puts all back.
        types("Sans", cx);
        screen.update_in(cx, |screen, window, cx| {
            assert!(screen.is_typing());
            assert!(!screen.may_close("Editor Settings".into(), window, cx));
            assert!(!screen.is_typing());
            assert_eq!((screen.edits, held()), (3, text("Sans")));
            screen.discard_changes(cx);
        });
        assert_eq!(held(), Some(like));

        // A drag over 600 ms in steps of 20 ms.
        let color = |red: u8| {
            ConfigValue::Color(Color {
                r: red,
                g: 0,
                b: 0,
                a: 255,
            })
        };
        let written = edits(cx);
        for step in 1..=30u8 {
            screen.update(cx, |screen, cx| {
                fields::write_later(screen, &id, color(step), false, false, cx);
            });
            waits(20, cx);
        }
        let during = screen.read_with(cx, |screen, _| screen.waiting.len());
        assert!(during <= 1);
        waits(400, cx);
        assert!(edits(cx) - written <= 3, "{} writes", edits(cx) - written);
        assert_eq!(held(), Some(color(30)), "the last one is written");
        screen.update(cx, |screen, cx| screen.discard_changes(cx));
        store::reset(&id).unwrap();
    }

    #[gpui::test]
    fn closing_with_unsaved_settings_asks_and_discarding_puts_them_back(cx: &mut TestAppContext) {
        let _settings = settings_lock();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        engine_state::register_default_settings();
        let mut screen = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| SettingsScreen::new(WindowKind::Editor, None, None, window, cx));
            screen = Some(view.clone());
            ui::Root::new(view.into(), window, cx)
        });
        let screen = screen.expect("the window was built");
        let asking = |screen: &SettingsScreen, cx: &gpui::App| -> bool {
            let confirm: &ConfirmHost = &screen.confirm;
            confirm.is_open(cx)
        };

        screen.update_in(cx, |screen, window, cx| {
            assert!(screen.may_close("Editor Settings".into(), window, cx));
            assert!(!asking(screen, cx));
        });

        let (id, was) = screen.update_in(cx, |screen, _, cx| {
            let (id, was) = a_switch(screen);
            fields::commit(
                screen,
                &id,
                engine_state::ConfigValue::Bool(!was),
                false,
                cx,
            );
            (id, was)
        });
        screen.update_in(cx, |screen, window, cx| {
            assert!(!screen.may_close("Editor Settings".into(), window, cx));
            assert!(asking(screen, cx));
            screen.discard_changes(cx);
            assert!(!screen.has_pending_changes);
        });
        assert_eq!(store::read(&id), Some(engine_state::ConfigValue::Bool(was)));
    }
}
