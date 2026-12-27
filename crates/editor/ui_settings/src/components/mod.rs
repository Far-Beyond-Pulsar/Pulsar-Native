//! The settings screen: a searchable navigation tree on the left (a
//! virtualized `uniform_list`, up to three levels deep) and the selected
//! page on the right (a measured `list`, so rows of any height never overlap
//! and a section jump lands exactly on its heading).

mod background;
mod content;
mod fields;
mod game;
mod multiuser;
mod save_bar;
mod sidebar;
mod temp_files;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui::{
    div, prelude::FluentBuilder as _, px, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ListAlignment, ListState, ParentElement as _, Render,
    SharedString, Styled, Subscription, UniformListScrollHandle, Window,
};
use ui::{
    confirm::{ConfirmHost, Confirmation},
    h_flex,
    input::{InputEvent, InputState},
    scroll::ScrollbarState,
    v_flex, ActiveTheme as _,
};

use crate::utils::model::{self, ContentRow, Page, SettingId, TreeRow, WindowKind, PLUGINS_FOLDER};
use crate::utils::store;

pub use fields::FieldState;
pub use save_bar::render_save_bar;

/// The width of the navigation tree.
const SIDEBAR_WIDTH: f32 = 280.0;

pub struct SettingsScreen {
    temp_files: temp_files::TempFiles,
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
    /// The sliders moved since their value was last written.
    pub(crate) moved_sliders: HashSet<SettingId>,
    /// The Game page's keys of the project file (the project window with a
    /// project open).
    pub(crate) game: Option<crate::utils::game::GameSettings>,
    /// The Multi user page's per-copy choices.
    pub(crate) multiuser: Option<crate::utils::multiuser::MultiUserSettings>,
    /// The Game page's asset pickers, by key.
    pub(crate) game_pickers: HashMap<String, game::GamePicker>,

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

        let game = project_path
            .as_deref()
            .filter(|_| kind == WindowKind::Project)
            .map(crate::utils::game::GameSettings::load);
        let multiuser = project_path
            .as_deref()
            .filter(|_| kind == WindowKind::Project)
            .map(crate::utils::multiuser::MultiUserSettings::load);
        let mut this = Self {
            ai_connections: None,
            temp_files: Default::default(),
            confirm: ConfirmHost::new(cx),
            kind,
            project_path,
            game,
            multiuser,
            game_pickers: HashMap::new(),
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
            selected_section: None,
            rows: Vec::new(),
            headings: Vec::new(),
            content,
            content_scrollbar: ScrollbarState::default(),
            pending_jump: None,
            fields: HashMap::new(),
            moved_sliders: HashSet::new(),
            has_pending_changes: false,
            edits: 0,
            unsaved: Vec::new(),
            restart_required: false,
            rebuilding: false,
            overrides_generation: pulsar_settings::overrides::generation(),
            _rebuild_watch: rebuild_watch,
            _subscriptions: vec![search_subscription],
        };
        crate::handlers::rebuild(&mut this);
        if let Some(page) = initial_page {
            crate::handlers::select_page_titled(&mut this, &page);
        }
        this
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

    /// Put back every setting changed since the last save.
    fn discard_changes(&mut self, cx: &mut Context<Self>) {
        for before in std::mem::take(&mut self.unsaved).into_iter().rev() {
            before.restore();
            crate::handlers::applied(before.id(), cx);
        }
        self.has_pending_changes = false;
        self.restart_required = false;
        self.fields.clear();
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
