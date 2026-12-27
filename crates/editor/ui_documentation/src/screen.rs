use std::path::PathBuf;

use gpui::{prelude::*, *};
use ui::{
    ActiveTheme, Root, TitleBar,
    collab::{Shared, proto::share::ShareEvent},
    confirm::{ConfirmHost, Confirmation},
    input::{InputEvent, InputState},
    resizable::{ResizableState, h_resizable, resizable_panel},
    scroll::ScrollbarState,
    v_flex,
};
use ui_common::translate;

use crate::components;
use crate::utils::{DocCategory, EngineDocsState, ManualDocsState, ProjectDocsState};

pub struct DocumentationWindow {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) current_category: DocCategory,
    pub(crate) sidebar_resizable_state: Entity<ResizableState>,

    pub(crate) engine_docs: EngineDocsState,
    pub(crate) project_docs: ProjectDocsState,
    pub(crate) manual_docs: ManualDocsState,

    /// The sidebar tree is one virtualized list shared by the three sources.
    pub(crate) tree_scroll: UniformListScrollHandle,
    pub(crate) tree_scrollbar: ScrollbarState,

    pub(crate) new_file_name: String,
    pub(crate) new_file_input_state: Entity<InputState>,
    pub(crate) show_new_file_dialog: bool,

    /// Asks before unsaved text of the open guide is lost.
    pub(crate) confirm: ConfirmHost,

    /// Others' edits of the shared session's texts.
    session_texts: Option<Subscription>,
    _disk_events: Task<()>,
}

impl DocumentationWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_with_project(window, cx, None)
    }

    pub fn new_with_project(
        window: &mut Window,
        cx: &mut Context<Self>,
        project_path: Option<PathBuf>,
    ) -> Self {
        let sidebar_resizable_state = ResizableState::new(cx);
        let project_root = project_path.or_else(|| std::env::current_dir().ok());

        let engine_docs = EngineDocsState::new(window, cx);
        let project_docs = ProjectDocsState::new(window, cx, project_root.clone());
        let manual_docs = ManualDocsState::new(window, cx, project_root.clone());

        let new_file_input_state = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_placeholder("getting-started", window, cx);
            state
        });

        cx.subscribe(
            &engine_docs.search_input_state.clone(),
            |this: &mut Self, state, _: &InputEvent, cx| {
                this.engine_docs.search_query = state.read(cx).value().to_string();
                this.engine_docs.rebuild_visible_list();
                cx.notify();
            },
        )
        .detach();

        cx.subscribe(
            &project_docs.search_input_state.clone(),
            |this: &mut Self, state, _: &InputEvent, cx| {
                this.project_docs.search_query = state.read(cx).value().to_string();
                this.project_docs.rebuild_visible_list();
                cx.notify();
            },
        )
        .detach();

        cx.subscribe(
            &manual_docs.editor_input_state.clone(),
            |this: &mut Self, _state, _: &InputEvent, cx| {
                this.manual_docs.update_preview(cx);
                cx.notify();
            },
        )
        .detach();

        cx.subscribe(
            &new_file_input_state.clone(),
            |this: &mut Self, state, _: &InputEvent, cx| {
                this.new_file_name = state.read(cx).value().to_string();
                cx.notify();
            },
        )
        .detach();

        // A session may start or end while the window is open.
        cx.observe_global_in::<Shared>(window, |this: &mut Self, window, cx| {
            this.sync_session(window, cx)
        })
        .detach();
        cx.on_release(|this, cx| this.manual_docs.unshare(cx))
            .detach();
        let mut events = engine_fs::subscribe();
        let disk_events = cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(event) = events.recv().await else {
                    continue;
                };
                let alive = this.update_in(cx, |this, window, cx| {
                    this.manual_docs.on_disk_event(&event, window, cx);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });

        let mut this = Self {
            focus_handle: cx.focus_handle(),
            current_category: DocCategory::Engine,
            sidebar_resizable_state,
            engine_docs,
            project_docs,
            manual_docs,
            tree_scroll: UniformListScrollHandle::new(),
            tree_scrollbar: ScrollbarState::default(),
            new_file_name: String::new(),
            new_file_input_state,
            show_new_file_dialog: false,
            confirm: ConfirmHost::new(cx),
            session_texts: None,
            _disk_events: disk_events,
        };
        this.sync_session(window, cx);
        this.manual_docs.load_file_tree(cx);
        this.project_docs.load(cx);
        let reported = cx.weak_entity();
        ui_common::close_hooks::report_unsaved(
            window,
            move |cx| {
                let docs = reported.upgrade()?;
                Some(docs.read(cx).manual_docs.unsaved_file_name()?.into())
            },
            cx,
        );
        // The platform's close asks as the title bar's does.
        let guarded = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            guarded
                .update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
        this
    }

    /// Whether the window may close now; with unsaved text it asks, and
    /// closes itself on yes.
    pub(crate) fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(name) = self.manual_docs.unsaved_file_name() else {
            return true;
        };
        self.confirm.ask(
            Confirmation::discard_unsaved(&[name.into()]),
            window,
            cx,
            |_, window, _| window.remove_window(),
        );
        cx.notify();
        false
    }

    fn sync_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A binding to a session that ended is dropped before rejoining.
        self.manual_docs.unshare(cx);
        self.session_texts = Shared::get(cx).map(|shared| {
            cx.subscribe(&shared.signal(), |this: &mut Self, _, event, cx| {
                if matches!(event, ShareEvent::Text { .. }) {
                    this.manual_docs.update_preview(cx);
                    cx.notify();
                }
            })
        });
        self.manual_docs.share(window, cx);
        cx.notify();
    }
}

impl Focusable for DocumentationWindow {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.confirm
            .focus_handle(cx)
            .unwrap_or_else(|| self.focus_handle.clone())
    }
}

impl Render for DocumentationWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = cx.theme().background;
        let sidebar = self.render_sidebar(cx);
        let content = self.render_content(window, cx);

        let close = cx.weak_entity();
        let title_bar = TitleBar::new()
            .on_close_window(move |_, window, cx| {
                let may_close = close
                    .update(cx, |this, cx| this.may_close(window, cx))
                    .unwrap_or(true);
                if may_close {
                    window.remove_window();
                }
            })
            .child(translate("Window.Title.Documentation"));

        let page = v_flex()
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .bg(background)
            .child(title_bar)
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("docs-split")
                        .state(self.sidebar_resizable_state.clone())
                        .child(resizable_panel().size(px(300.0)).child(sidebar))
                        .child(resizable_panel().child(content)),
                ),
            )
            .when(self.show_new_file_dialog, |this| {
                this.child(components::render_new_file_dialog(self, cx))
            });
        self.confirm.wrap(page)
    }
}

#[window_manager::register_window]
impl window_manager::PulsarWindow for DocumentationWindow {
    type Params = ();

    fn window_name() -> &'static str {
        "DocumentationWindow"
    }

    fn window_options(_: &()) -> gpui::WindowOptions {
        window_manager::default_window_options(1180.0, 760.0)
    }

    fn build(_: (), window: &mut Window, cx: &mut App) -> gpui::Entity<Self> {
        cx.new(|cx| DocumentationWindow::new_with_project(window, cx, None))
    }
}

pub fn create_documentation_window(window: &mut Window, cx: &mut App) -> Entity<Root> {
    create_documentation_window_with_project(window, cx, None)
}

pub fn create_documentation_window_with_project(
    window: &mut Window,
    cx: &mut App,
    project_path: Option<PathBuf>,
) -> Entity<Root> {
    let docs = cx.new(|cx| DocumentationWindow::new_with_project(window, cx, project_path));
    cx.new(|cx| Root::new(docs.into(), window, cx))
}
