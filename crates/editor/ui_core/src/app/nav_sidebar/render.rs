//! Drawing the unified sidebar: the icon rail, and the drawer that opens over
//! the editor on hover (or sits beside it when kept open). Rows and rail icons
//! drag like tabs; group headers take dropped tabs; a row's context menu pins,
//! groups and closes. The content tree is drawn by [`super::content`].

use gpui::{
    div, prelude::*, px, uniform_list, AnyElement, App, Context, DragMoveEvent, ElementId, Entity,
    Hsla, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Render, SharedString,
    Window,
};
use rust_i18n::t;
use std::sync::Arc;
use std::time::Duration;
use ui::button::{Button, ButtonVariants as _};
use ui::dock::{DragPanel, PanelView};
use ui::input::TextInput;
use ui::menu::context_menu::ContextMenuExt as _;
use ui::menu::PopupMenuItem;
use ui::scroll::Scrollbar;
use ui::tooltip::{HoverTooltip, Tooltip};
use ui::{h_flex, v_flex, ActiveTheme as _, Icon, IconName, Sizable as _};
use ui_common::tokens;

use super::model::{SectionId, SidebarSection, SidebarTab, TabSection};
use super::panes::{Pane, PaneKind};
use super::{pinned_open, NavSidebar};

/// Width of the collapsed icon rail.
pub(crate) const RAIL_WIDTH: f32 = 48.;
/// Width of the activity bar on the sidebar's far left, VS Code style.
pub(crate) const ACTIVITY_WIDTH: f32 = 48.;

struct HorizontalTabPreviewTooltip {
    sidebar: Entity<NavSidebar>,
    key: super::model::TabKey,
    title: String,
}

impl Render for HorizontalTabPreviewTooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = v_flex().gap_1().p_2().child(self.title.clone());
        if let Some(image) = self.sidebar.read(cx).preview_for(&self.key) {
            content.child(
                gpui::img(gpui::ImageSource::Render(image))
                    .w(px(320.))
                    .h(px(180.)),
            )
        } else {
            content
        }
    }
}

pub(crate) fn decorate_horizontal_tab_preview(
    sidebar: Entity<NavSidebar>,
    panel: Arc<dyn PanelView>,
    trigger: AnyElement,
    cx: &mut App,
) -> AnyElement {
    let file_path = panel.panel_file_path(cx);
    let key = super::model::TabKey::of(panel.panel_name(cx), file_path.as_deref());
    let title = file_path
        .as_deref()
        .and_then(std::path::Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .or_else(|| panel.tab_name(cx).map(|name| name.to_string()))
        .unwrap_or_else(|| panel.panel_name(cx).to_string());
    let preview_id = panel.panel_id(cx).as_u64();
    let hover_sidebar = sidebar.downgrade();
    let tooltip_sidebar = sidebar.clone();
    let hover_key = key.clone();
    let capture_panel = panel.clone();
    let trigger = div().child(trigger).on_hover(move |hovered, window, cx| {
        let _ = hover_sidebar.update(cx, |sidebar, cx| {
            sidebar.hover_preview(hover_key.clone(), *hovered, cx)
        });
        if *hovered {
            let app = hover_sidebar
                .read_with(cx, |sidebar, _| sidebar.app.clone())
                .ok();
            if let Some(app) = app {
                let panel = capture_panel.clone();
                let _ = app.update(cx, |app, cx| {
                    app.capture_panel_preview(panel, window, cx);
                });
            }
        }
    });

    HoverTooltip::new(
        (
            ElementId::NamedInteger("tab-preview".into(), preview_id),
            "horizontal",
        ),
        trigger,
        move |window, cx| {
            let sidebar = tooltip_sidebar.clone();
            let key = key.clone();
            let title = title.clone();
            let preview = cx.new(|cx| {
                cx.observe(&sidebar, |_, _, cx| cx.notify()).detach();
                HorizontalTabPreviewTooltip {
                    sidebar,
                    key,
                    title,
                }
            });
            Tooltip::element(move |_, _| preview.clone()).build(window, cx)
        },
    )
    .with_delay_from({
        let sidebar = sidebar.clone();
        move |cx| {
            if sidebar.read_with(cx, |sidebar, _| sidebar.preview_hover_ready) {
                Duration::ZERO
            } else {
                Duration::from_millis(1200)
            }
        }
    })
    .into_any_element()
}
/// Width of the open sidebar.
pub(crate) const DRAWER_WIDTH: f32 = 272.;
/// The drawer's resizable bounds, for dragging its right edge.
pub(crate) const MIN_DRAWER_WIDTH: f32 = 200.;
pub(crate) const MAX_DRAWER_WIDTH: f32 = 900.;
/// Width of the drawer while an embedded section (Extensions, Tasks) shows:
/// those views are built for windows and need more room than the panes do.
pub(crate) const WIDE_DRAWER_WIDTH: f32 = 560.;
const ROW_HEIGHT: f32 = 28.;

fn tab_icon(tab: &SidebarTab) -> IconName {
    tab.icon.clone().unwrap_or(match tab.key {
        super::model::TabKey::Panel(_) => IconName::Globe,
        super::model::TabKey::File(_) => IconName::Page,
    })
}

/// The tab's icon; a sleeping tab carries the green leaf in its lower right corner.
fn tab_icon_element(tab: &SidebarTab, size: f32, color: Hsla) -> gpui::AnyElement {
    let icon = Icon::new(tab_icon(tab)).size(px(size)).text_color(color);
    if tab.asleep {
        ui::dock::with_sleeping_badge(icon, px(8.)).into_any_element()
    } else {
        icon.into_any_element()
    }
}

/// What the sidebar shows of the editor, read once per render.
pub(super) struct EditorView {
    pub tabs: Vec<SidebarTab>,
    /// A tab drag for each entry of `tabs`, when it is open.
    pub drags: Vec<Option<DragPanel>>,
    /// How far above the bottom the hover drawer stops: the floating file
    /// drawer's height, so it does not cover the assets.
    pub overlay_bottom: Pixels,
}

impl Render for NavSidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let Some(view) = self.editor_view(cx) else {
            return div().into_any_element();
        };
        let sections = self.model.sections(&view.tabs);
        let activity_bar = self.render_activity_bar(cx);
        if self.drawer_inline() {
            h_flex()
                .id("nav-sidebar")
                .debug_selector(|| "nav-sidebar".into())
                .h_full()
                .flex_none()
                .child(activity_bar)
                .child(self.render_sidebar_drawer(sections, &view, false, window, cx))
                .into_any_element()
        } else {
            h_flex()
                .id("nav-sidebar")
                .debug_selector(|| "nav-sidebar".into())
                .h_full()
                .flex_none()
                .child(activity_bar)
                .child(self.render_sidebar_rail(&sections, &view, cx))
                .into_any_element()
        }
    }
}

/// The drawer that opens over the editor while the rail is hovered.
///
/// A view of its own, drawn in the editor area after the editor so it lies on
/// top, rather than a `deferred` overlay inside the sidebar: a cached view
/// replaying a deferred draw that itself opened deferred draws (a right-click
/// menu) replays the wrong ones, and this keeps the sidebar cacheable.
pub struct NavSidebarOverlay {
    sidebar: gpui::Entity<NavSidebar>,
}

impl NavSidebarOverlay {
    pub fn new(sidebar: gpui::Entity<NavSidebar>) -> Self {
        Self { sidebar }
    }
}

impl Render for NavSidebarOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let drawer = self.sidebar.update(cx, |sidebar, cx| {
            // An embedded section's view sits beside the editor already; the
            // hover overlay is only for the Files rail.
            if pinned_open() || !sidebar.hover.is_open() || !sidebar.model.section.is_files() {
                return None;
            }
            let view = sidebar.editor_view(cx)?;
            let sections = sidebar.model.sections(&view.tabs);
            let drawer = sidebar.render_sidebar_drawer(sections, &view, true, window, cx);
            Some((drawer, view.overlay_bottom))
        });
        match drawer {
            Some((drawer, bottom)) => div()
                .absolute()
                .top_0()
                .left_0()
                .bottom(bottom)
                .child(drawer)
                .into_any_element(),
            None => div().into_any_element(),
        }
    }
}

impl NavSidebar {
    /// What the sidebar shows of the editor, or `None` once it is gone.
    fn editor_view(&self, cx: &gpui::App) -> Option<EditorView> {
        let app = self.app.upgrade()?;
        let app = app.read(cx);
        let open = app.center_tab_list(cx);
        let drags = open
            .iter()
            .map(|open| ui::dock::TabPanel::tab_drag(&open.tabs, open.local_ix, cx))
            .collect();
        let state = &app.state;
        Some(EditorView {
            tabs: app.sidebar_tabs(cx),
            drags,
            overlay_bottom: if state.chrome.drawer_open && !state.chrome.drawer_docked {
                px(state.chrome.drawer_height)
            } else {
                px(0.)
            },
        })
    }
}

impl NavSidebar {
    /// The activity bar on the sidebar's far left, VS Code style: one icon per
    /// section, plus the agent chat toggle that moved here from the footer.
    fn render_activity_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let section = self.model.section;

        // The same `Button` the statusbar uses: its click dispatch is proven,
        // a raw div's is not inside this cached view.
        let button = |id: &'static str,
                      icon: IconName,
                      tooltip: std::borrow::Cow<'static, str>,
                      active: bool| {
            let mut btn = Button::new(id)
                .ghost()
                // Button applies its own icon size. Large gives a 24 px icon
                // and a 44 px hit target inside the activity bar.
                .large()
                .icon(Icon::new(icon).text_color(if active {
                    theme.primary
                } else {
                    theme.muted_foreground
                }))
                .rounded(px(4.))
                .tooltip(tooltip);
            if active {
                btn = btn.bg(theme.primary.opacity(0.15));
            }
            btn
        };

        let files = button(
            "nav-activity-files",
            IconName::Page,
            t!("Sidebar.Files"),
            section.is_files(),
        )
        .on_click(
            cx.listener(|sidebar, _, _, cx| sidebar.select_section(SidebarSection::Files, cx)),
        );
        let extensions = button(
            "nav-activity-extensions",
            IconName::Puzzle,
            t!("Sidebar.Extensions"),
            section == SidebarSection::Extensions,
        )
        .on_click(
            cx.listener(|sidebar, _, _, cx| sidebar.select_section(SidebarSection::Extensions, cx)),
        );
        let agents = button(
            "nav-activity-agents",
            IconName::Bot,
            t!("Sidebar.AgentChat"),
            section == SidebarSection::Agents,
        )
        .on_click(
            cx.listener(|sidebar, _, _, cx| sidebar.select_section(SidebarSection::Agents, cx)),
        );
        let tasks = button(
            "nav-activity-tasks",
            IconName::TaskList,
            t!("Sidebar.Tasks"),
            section == SidebarSection::Tasks,
        )
        .on_click(
            cx.listener(|sidebar, _, _, cx| sidebar.select_section(SidebarSection::Tasks, cx)),
        );

        v_flex()
            .id("nav-activity-bar")
            .debug_selector(|| "nav-activity-bar".into())
            .w(px(ACTIVITY_WIDTH))
            .h_full()
            .flex_none()
            .items_center()
            .gap_1()
            .py_2()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(files)
            .child(extensions)
            .child(agents)
            .child(tasks)
            .into_any_element()
    }

    /// An embedded section's view: the plugin manager, agent chat or tasks
    /// panel, made on first open and kept for the session.
    fn render_section_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.model.section {
            SidebarSection::Extensions => {
                let view = self.extensions_view.get_or_insert_with(|| {
                    cx.new(|cx| ui_plugin_manager::PluginManagerWindow::new_embedded(window, cx))
                });
                div()
                    .size_full()
                    .child(gpui::AnyView::from(view.clone()))
                    .into_any_element()
            }
            SidebarSection::Agents => {
                // A second AgentChatPanel instance for the sidebar. The dock's
                // copy stays there; chat history is shared via `.pulsar/chats/`
                // on disk, so both see the same conversations.
                let view = self.agents_view.get_or_insert_with(|| {
                    let app = self.app.upgrade().expect("app alive during render");
                    let dock_area = app.read(cx).state.dock_area.clone();
                    let center_tabs = app.read(cx).state.center_tabs.clone();
                    cx.new(|cx| {
                        crate::app::agent_chat_panel::AgentChatPanel::new(
                            dock_area,
                            center_tabs,
                            window,
                            cx,
                        )
                    })
                });
                div()
                    .size_full()
                    .child(gpui::AnyView::from(view.clone()))
                    .into_any_element()
            }
            SidebarSection::Tasks => {
                if self.tasks_view.is_none() {
                    self.tasks_view = ui_common::editor_tools::tasks_view(window, cx);
                }
                match &self.tasks_view {
                    Some(view) => div().size_full().child(view.clone()).into_any_element(),
                    None => div()
                        .p_3()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("Sidebar.NoTaskTool").to_string())
                        .into_any_element(),
                }
            }
            SidebarSection::Files => div().into_any_element(),
        }
    }

    fn render_sidebar_rail(
        &self,
        sections: &[TabSection],
        view: &EditorView,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = cx.theme().clone();
        let mut icons = v_flex()
            .id("nav-rail-tabs")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .items_center()
            .gap_1()
            .py_1();
        for (ix, section) in sections.iter().enumerate() {
            if ix > 0 {
                icons = icons.child(div().w(px(20.)).h(px(1.)).my_1().bg(theme.sidebar_border));
            }
            for tab in &section.tabs {
                icons = icons.child(self.render_rail_tab(tab, drag_of(&view.drags, tab), cx));
            }
        }

        v_flex()
            .id("nav-rail")
            .debug_selector(|| "nav-sidebar-rail".into())
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_none()
            .items_center()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .on_hover(
                cx.listener(|sidebar, hovered: &bool, _, cx| sidebar.hover_rail(*hovered, cx)),
            )
            .child(
                div().py_2().child(
                    Button::new("nav-rail-expand")
                        .ghost()
                        .small()
                        .icon(IconName::PanelLeftOpen)
                        .tooltip(t!("Sidebar.KeepOpen"))
                        .on_click(
                            cx.listener(|sidebar, _, _, cx| sidebar.set_pinned_open(true, cx)),
                        ),
                ),
            )
            .child(icons)
    }

    fn render_rail_tab(
        &self,
        tab: &SidebarTab,
        drag: Option<DragPanel>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let title: SharedString = tab.title.clone().into();
        let row = tab.clone();
        div()
            .id(ElementId::Name(
                format!("nav-rail-tab-{:?}", tab.key).into(),
            ))
            .relative()
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius)
            .cursor_pointer()
            .when(tab.active, |el| el.bg(theme.sidebar_accent))
            .hover(|el| el.bg(theme.list_hover))
            .when(!tab.is_open(), |el| el.opacity(0.5))
            .child(tab_icon_element(
                tab,
                16.,
                if tab.active {
                    theme.primary
                } else {
                    theme.muted_foreground
                },
            ))
            .when(tab.unsaved, |el| {
                el.child(
                    unsaved_dot(theme.warning)
                        .absolute()
                        .top(px(5.))
                        .right(px(5.)),
                )
            })
            .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
            .when_some(drag, |el, drag| el.on_drag(drag, drag_preview))
            .on_click(
                cx.listener(move |sidebar, _, window, cx| sidebar.activate_tab(&row, window, cx)),
            )
            .into_any_element()
    }

    fn render_sidebar_drawer(
        &mut self,
        sections: Vec<TabSection>,
        view: &EditorView,
        overlay: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let keep_open = !overlay;
        let section = self.model.section;

        let header = h_flex()
            .h(px(36.))
            .flex_none()
            .px_3()
            .justify_between()
            .border_b_1()
            .border_color(theme.sidebar_border)
            .child(section_caption(section.title(), cx))
            .child(
                Button::new("nav-drawer-keep-open")
                    .ghost()
                    .xsmall()
                    .icon(if keep_open {
                        IconName::PinSlash
                    } else {
                        IconName::Pin
                    })
                    .tooltip(if keep_open {
                        t!("Sidebar.OpenOnHover")
                    } else {
                        t!("Sidebar.KeepOpen")
                    })
                    .on_click(cx.listener(move |sidebar, _, _, cx| {
                        sidebar.set_pinned_open(!keep_open, cx)
                    })),
            );

        // The Files section stacks its panes, VS Code style: each scrolls on
        // its own, and the border between two open ones drags. Another
        // section's view fills the drawer instead.
        let body = if section.is_files() {
            self.editor_list = std::rc::Rc::new(EditorList::new(sections, view.drags.clone()));
            let stack = self.model.panes.clone();
            let mut panes = v_flex().flex_1().min_h_0();
            for (index, pane) in stack.panes().iter().enumerate() {
                let body = (!pane.collapsed).then(|| match pane.kind {
                    PaneKind::Editors => self.render_editors_pane(cx),
                    PaneKind::Content => self.render_content_tree(window, cx),
                });
                panes = panes.child(self.render_pane(index, *pane, body, cx));
                if index + 1 < stack.panes().len() {
                    if let Some(pair) = stack.border_panes(index) {
                        panes = panes.child(self.render_pane_border(index, pair, cx));
                    }
                }
            }
            panes.into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .child(self.render_section_view(window, cx))
                .into_any_element()
        };

        v_flex()
            .id("nav-drawer")
            .debug_selector(|| "nav-sidebar-drawer".into())
            .relative()
            .w(px(self.drawer_width()))
            .flex_none()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .h_full()
            .when(overlay, |el| {
                el.border_b_1()
                    .shadow_xl()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            })
            .on_hover(
                cx.listener(|sidebar, hovered: &bool, _, cx| sidebar.hover_drawer(*hovered, cx)),
            )
            .when(self.border_drag.is_some(), |el| {
                el.on_mouse_move(cx.listener(|sidebar, event: &MouseMoveEvent, _, cx| {
                    sidebar.drag_border(event.position.y, cx)
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|sidebar, _, _, cx| sidebar.end_border_drag(cx)),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|sidebar, _, _, cx| sidebar.end_border_drag(cx)),
                )
            })
            // Ending the width drag: inside the drawer (`on_mouse_up`) or
            // anywhere outside it (`on_mouse_up_out`, capture phase) — the
            // pointer is usually over the editor while widening.
            .when(self.width_drag.is_some(), |el| {
                el.on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|sidebar, _, _, cx| sidebar.end_width_drag(cx)),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|sidebar, _, _, cx| sidebar.end_width_drag(cx)),
                )
            })
            .when(section != SidebarSection::Agents, |el| el.child(header))
            .child(body)
            .child(self.render_resize_handle(cx))
            .into_any_element()
    }

    /// The drawer's right edge: drag it to resize the drawer. gpui tracks the
    /// gesture window-wide once started (`on_drag` + `on_drag_move`), so the
    /// width keeps following the pointer over the editor; the drawer itself
    /// ends the drag on mouse up, inside or out.
    fn render_resize_handle(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        div()
            .id("nav-drawer-resize")
            .debug_selector(|| "nav-sidebar-drawer-resize".into())
            .absolute()
            .top_0()
            .right_0()
            .w(px(5.))
            .h_full()
            .cursor_ew_resize()
            .when(self.width_drag.is_some(), |el| {
                el.bg(theme.primary.opacity(0.6))
            })
            .when(self.width_drag.is_none(), |el| {
                el.hover(|el| el.bg(theme.primary.opacity(0.4)))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |sidebar, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    sidebar.start_width_drag(event.position.x, cx);
                }),
            )
            .on_drag(super::DragResizeDrawer, |drag, _, _, cx| {
                cx.stop_propagation();
                cx.new(|_| drag.clone())
            })
            .on_drag_move(cx.listener(
                move |sidebar, e: &DragMoveEvent<super::DragResizeDrawer>, _, cx| {
                    sidebar.drag_width(e.event.position.x, cx);
                },
            ))
            .into_any_element()
    }

    /// A pane: its header, and its body when open, which scrolls with a
    /// scrollbar and takes its share of the height.
    fn render_pane(
        &self,
        index: usize,
        pane: Pane,
        body: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let kind = pane.kind;
        let title = kind.title();

        let actions = match kind {
            PaneKind::Editors if !pane.collapsed => Some(
                Button::new("nav-drawer-new-group")
                    .ghost()
                    .xsmall()
                    .icon(IconName::FolderPlus)
                    .tooltip(t!("Sidebar.NewGroup"))
                    .on_click(cx.listener(|sidebar, _, window, cx| {
                        cx.stop_propagation();
                        sidebar.new_group(None, window, cx)
                    })),
            ),
            _ => None,
        };
        let header = h_flex()
            .id(ElementId::NamedInteger(
                "nav-pane-header".into(),
                index as u64,
            ))
            .debug_selector(move || format!("nav-pane-{title}"))
            .h(px(26.))
            .flex_none()
            .px_1()
            .gap_1()
            .cursor_pointer()
            .when(index > 0, |el| {
                el.border_t_1().border_color(theme.sidebar_border)
            })
            .hover(|el| el.bg(theme.list_hover))
            .child(
                Icon::new(if pane.collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .size(tokens::ICON_ROW)
                .text_color(theme.muted_foreground),
            )
            .child(div().flex_1().child(section_caption(title, cx)))
            .children(actions)
            .on_click(cx.listener(move |sidebar, _, _, cx| sidebar.toggle_pane(kind, cx)));

        let Some(body) = body else {
            return v_flex().flex_none().child(header).into_any_element();
        };
        let pane_view = self.pane_view(kind);
        let height = pane_view.height.clone();
        let mut column = v_flex().min_h_0().child(header).child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .on_frame(move |geometry, _, _| height.set(f32::from(geometry.bounds.size.height)))
                .child(
                    // The body is a windowed list that scrolls itself and
                    // draws only the rows in view.
                    div()
                        .id(ElementId::NamedInteger(
                            "nav-pane-body".into(),
                            index as u64,
                        ))
                        .debug_selector(move || format!("nav-pane-body-{title}"))
                        .size_full()
                        .child(body),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .child(Scrollbar::vertical(&pane_view.scrollbar, &pane_view.scroll)),
                ),
        );
        // Open panes share the height by weight.
        let style = column.style();
        style.flex_grow = Some(pane.weight);
        style.flex_shrink = Some(1.);
        style.flex_basis = Some(px(0.).into());
        column.into_any_element()
    }

    /// The draggable border under pane `index`, between open panes `pair`.
    fn render_pane_border(
        &self,
        index: usize,
        pair: (usize, usize),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let active = self.is_dragging_border(index);
        div()
            .id(ElementId::NamedInteger(
                "nav-pane-border".into(),
                index as u64,
            ))
            .debug_selector(move || format!("nav-pane-border-{index}"))
            .h(px(4.))
            .w_full()
            .flex_none()
            .cursor_ns_resize()
            .when(active, |el| el.bg(theme.primary))
            .when(!active, |el| {
                el.hover(|el| el.bg(theme.primary.opacity(0.5)))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |sidebar, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    sidebar.start_border_drag(pair, event.position.y, cx);
                }),
            )
            .into_any_element()
    }

    /// The open editors, grouped, as a windowed list: only the rows in view
    /// are built.
    fn render_editors_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.editor_list.rows.len();
        div()
            .size_full()
            .on_hover(cx.listener(|sidebar, hovered: &bool, _, cx| {
                sidebar.preview_area_hovered(*hovered, cx)
            }))
            .child(
                uniform_list(
                    "nav-editors-list",
                    count,
                    cx.processor(|sidebar, range: std::ops::Range<usize>, _window, cx| {
                        let list = sidebar.editor_list.clone();
                        range
                            .filter_map(|ix| list.rows.get(ix).copied())
                            .map(|row| sidebar.render_editor_row(&list, row, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.pane_view(PaneKind::Editors).scroll)
                .size_full(),
            )
            .into_any_element()
    }

    /// One row of the editors pane, in a cell of the list's fixed row height.
    fn render_editor_row(
        &self,
        list: &EditorList,
        row: EditorRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let cell = || div().w_full().h(px(ROW_HEIGHT)).px_1();
        match row {
            EditorRow::Header(section) => cell()
                .pt_1()
                .child(self.render_section_header(&list.sections[section], cx))
                .into_any_element(),
            EditorRow::Tab(section, tab) => {
                let tab = &list.sections[section].tabs[tab];
                cell()
                    .child(self.render_tab_row(tab, drag_of(&list.drags, tab), cx))
                    .into_any_element()
            }
            EditorRow::Hint => cell()
                .flex()
                .items_center()
                .pl(px(22.))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t!("Sidebar.DragEditors").to_string())
                .into_any_element(),
            EditorRow::Empty => cell()
                .flex()
                .items_center()
                .px_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t!("Sidebar.NoOpenEditors").to_string())
                .into_any_element(),
        }
    }

    fn render_section_header(&self, section: &TabSection, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let id = section.id.clone();
        let drop_id = section.id.clone();
        let label = section.label.clone();
        let count = section.tabs.len();
        let pinned = section.id == SectionId::Pinned;
        let custom = match section.id {
            SectionId::Custom(id) => Some(id),
            _ => None,
        };
        let rename_field = custom.and_then(|id| self.rename_field(id).cloned());
        let header_group: SharedString = format!("nav-section-{:?}", section.id).into();

        let title = match &rename_field {
            Some(field) => TextInput::new(field).xsmall().into_any_element(),
            None => div()
                .flex_1()
                .truncate()
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(label)
                .into_any_element(),
        };

        let header = h_flex()
            .id(ElementId::Name(header_group.clone()))
            .group(header_group.clone())
            .h(px(24.))
            .px_2()
            .gap_1()
            .rounded(theme.radius)
            .cursor_pointer()
            .text_xs()
            .text_color(theme.muted_foreground)
            .hover(|el| el.text_color(theme.sidebar_foreground))
            // Dropping a dragged tab here moves it into this section.
            .drag_over::<DragPanel>({
                let (bg, fg) = (theme.drop_target, theme.sidebar_foreground);
                move |style, _, _, _| style.bg(bg).text_color(fg)
            })
            .on_drop(cx.listener(move |sidebar, drag: &DragPanel, _, cx| {
                sidebar.drop_on_section(&drop_id, drag, cx)
            }))
            .child(
                Icon::new(if section.collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .size(tokens::ICON_ROW),
            )
            .when(pinned, |el| {
                el.child(Icon::new(IconName::Pin).size(tokens::ICON_ROW))
            })
            .when(custom.is_some(), |el| {
                el.child(Icon::new(IconName::Group).size(tokens::ICON_ROW))
            })
            .child(title)
            .when_some(custom.filter(|_| rename_field.is_none()), |el, group| {
                el.child(
                    h_flex()
                        .invisible()
                        .group_hover(header_group.clone(), |el| el.visible())
                        .child(
                            Button::new(ElementId::Name(format!("{header_group}-rename").into()))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Edit)
                                .tooltip(t!("Sidebar.RenameGroup"))
                                .on_click(cx.listener(move |sidebar, _, window, cx| {
                                    cx.stop_propagation();
                                    sidebar.start_group_rename(group, window, cx);
                                })),
                        )
                        .child(
                            Button::new(ElementId::Name(format!("{header_group}-delete").into()))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Trash)
                                .tooltip(t!("Sidebar.RemoveGroup"))
                                .on_click(cx.listener(move |sidebar, _, _, cx| {
                                    cx.stop_propagation();
                                    sidebar.delete_group(group, cx);
                                })),
                        ),
                )
            })
            .child(div().px_1().child(count.to_string()))
            .on_click(
                cx.listener(move |sidebar, event: &gpui::ClickEvent, window, cx| {
                    match (custom, event.click_count()) {
                        (Some(group), 2) => sidebar.start_group_rename(group, window, cx),
                        _ => sidebar.toggle_section(&id, cx),
                    }
                }),
            );

        header.into_any_element()
    }

    fn render_tab_row(
        &self,
        tab: &SidebarTab,
        drag: Option<DragPanel>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let pinned = self.model.is_pinned(&tab.key);
        let group: SharedString = format!("nav-tab-{:?}", tab.key).into();
        let activate = tab.clone();
        let pin_key = tab.key.clone();
        let hover_key = tab.key.clone();
        let preview_title = tab.title.clone();
        let preview_key = tab.key.clone();
        let preview_sidebar = cx.entity().downgrade();
        let preview_delay = if self.preview_hover_ready {
            Duration::ZERO
        } else {
            Duration::from_millis(1200)
        };
        let close_index = tab.index;
        let menu = self.tab_row_menu(tab, cx);

        let row = h_flex()
            .id(ElementId::Name(group.clone()))
            .group(group.clone())
            .h(px(ROW_HEIGHT))
            .pl(px(22.))
            .pr_1()
            .gap_2()
            .rounded(theme.radius)
            .cursor_pointer()
            .text_sm()
            .text_color(theme.sidebar_foreground)
            .when(tab.active, |el| {
                el.bg(theme.sidebar_accent)
                    .text_color(theme.sidebar_accent_foreground)
            })
            .when(!tab.active, |el| el.hover(|el| el.bg(theme.list_hover)))
            .when(!tab.is_open(), |el| el.text_color(theme.muted_foreground))
            .child(tab_icon_element(
                tab,
                14.,
                if tab.active {
                    theme.primary
                } else {
                    theme.muted_foreground
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(tab.asleep, |el| el.italic().opacity(0.6))
                    .child(tab.title.clone()),
            )
            .when(tab.unsaved, |el| el.child(unsaved_dot(theme.warning)))
            .child(
                h_flex()
                    .gap_0p5()
                    .invisible()
                    .group_hover(group.clone(), |el| el.visible())
                    .child(
                        Button::new(ElementId::Name(format!("{group}-pin").into()))
                            .ghost()
                            .xsmall()
                            .icon(if pinned {
                                IconName::PinSlash
                            } else {
                                IconName::Pin
                            })
                            .tooltip(if pinned {
                                t!("Sidebar.Unpin")
                            } else {
                                t!("Sidebar.Pin")
                            })
                            .on_click(cx.listener(move |sidebar, _, _, cx| {
                                cx.stop_propagation();
                                sidebar.toggle_pin(&pin_key, cx);
                            })),
                    )
                    .when_some(close_index, |el, index| {
                        el.child(
                            Button::new(ElementId::Name(format!("{group}-close").into()))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .tooltip(t!("Sidebar.Close"))
                                .on_click(cx.listener(move |sidebar, _, window, cx| {
                                    cx.stop_propagation();
                                    sidebar.close_tab(index, window, cx);
                                })),
                        )
                    }),
            )
            .when_some(drag, |el, drag| el.on_drag(drag, drag_preview))
            .on_hover(cx.listener(move |sidebar, hovered: &bool, _, cx| {
                sidebar.hover_preview(hover_key.clone(), *hovered, cx)
            }))
            .on_click(cx.listener(move |sidebar, _, window, cx| {
                sidebar.activate_tab(&activate, window, cx)
            }))
            .context_menu(menu)
            .into_any_element();

        HoverTooltip::new(
            (ElementId::Name(group), "tab-preview"),
            row,
            move |window, cx| {
                let preview_title = preview_title.clone();
                let image = preview_sidebar
                    .read_with(cx, |sidebar, _| sidebar.preview_for(&preview_key))
                    .ok()
                    .flatten();
                Tooltip::element(move |_, _| {
                    let content = v_flex().gap_1().p_2().child(preview_title.clone());
                    if let Some(image) = image.clone() {
                        content.child(
                            gpui::img(gpui::ImageSource::Render(image))
                                .w(px(320.))
                                .h(px(180.)),
                        )
                    } else {
                        content
                    }
                })
                .build(window, cx)
            },
        )
        .with_delay(preview_delay)
        .into_any_element()
    }

    /// A row's right-click menu: pin, group and close.
    fn tab_row_menu(
        &self,
        tab: &SidebarTab,
        cx: &mut Context<Self>,
    ) -> impl Fn(
        ui::popup_menu::PopupMenu,
        &mut Window,
        &mut Context<ui::popup_menu::PopupMenu>,
    ) -> ui::popup_menu::PopupMenu
           + 'static {
        let sidebar = cx.entity().downgrade();
        let model = &self.model;
        let key = tab.key.clone();
        let pinned = model.is_pinned(&key);
        let current = model.group_of(&key);
        let groups: Vec<(u32, String)> = model
            .groups()
            .iter()
            .filter(|g| Some(g.id) != current)
            .map(|g| (g.id, g.name.clone()))
            .collect();
        let close_index = tab.index;

        move |mut menu, _, cx| {
            hold_while_open(&sidebar, cx);
            let k = key.clone();
            menu = menu.item(
                PopupMenuItem::new(if pinned {
                    t!("Sidebar.Unpin")
                } else {
                    t!("Sidebar.Pin")
                })
                .on_click(on(&sidebar, move |sidebar, _, cx| {
                    sidebar.toggle_pin(&k, cx)
                })),
            );
            menu = menu.separator();
            let k = key.clone();
            menu = menu.item(
                PopupMenuItem::new(t!("Sidebar.NewGroupWithEditor"))
                    .on_click(on(&sidebar, move |sidebar, window, cx| {
                        sidebar.new_group(Some(k.clone()), window, cx)
                    })),
            );
            for (id, name) in &groups {
                let k = key.clone();
                let id = *id;
                menu = menu.item(
                    PopupMenuItem::new(format!("Move to {name}"))
                        .on_click(on(&sidebar, move |sidebar, _, cx| {
                            sidebar.move_tab(&k, Some(id), cx)
                        })),
                );
            }
            if current.is_some() {
                let k = key.clone();
                menu = menu.item(
                    PopupMenuItem::new(t!("Sidebar.RemoveFromGroup"))
                        .on_click(on(&sidebar, move |sidebar, _, cx| {
                            sidebar.move_tab(&k, None, cx)
                        })),
                );
            }
            if let Some(index) = close_index {
                menu = menu.separator().item(
                    PopupMenuItem::new(t!("Sidebar.Close"))
                        .on_click(on(&sidebar, move |sidebar, window, cx| {
                            sidebar.close_tab(index, window, cx)
                        })),
                );
            }
            menu
        }
    }
}

/// The tab drag for `tab`, when it is open.
fn drag_of(drags: &[Option<DragPanel>], tab: &SidebarTab) -> Option<DragPanel> {
    tab.index
        .and_then(|index| drags.get(index).cloned().flatten())
}

/// One row of the editors pane. Rows are a fixed height so the pane can
/// window them.
#[derive(Clone, Copy, Debug)]
pub(super) enum EditorRow {
    /// Section `0`'s header.
    Header(usize),
    /// Tab `1` of section `0`.
    Tab(usize, usize),
    /// The hint in an empty group of the user's.
    Hint,
    /// No editors are open.
    Empty,
}

/// What the editors pane draws, flattened: the sections, a drag for each open
/// tab, and one entry per visible row.
#[derive(Default)]
pub(super) struct EditorList {
    sections: Vec<TabSection>,
    drags: Vec<Option<DragPanel>>,
    rows: Vec<EditorRow>,
}

impl EditorList {
    pub(super) fn new(sections: Vec<TabSection>, drags: Vec<Option<DragPanel>>) -> Self {
        let mut rows = Vec::new();
        for (ix, section) in sections.iter().enumerate() {
            rows.push(EditorRow::Header(ix));
            if section.collapsed {
                continue;
            }
            if section.tabs.is_empty() && matches!(section.id, SectionId::Custom(_)) {
                rows.push(EditorRow::Hint);
            }
            rows.extend((0..section.tabs.len()).map(|tab| EditorRow::Tab(ix, tab)));
        }
        if sections.is_empty() {
            rows.push(EditorRow::Empty);
        }
        Self {
            sections,
            drags,
            rows,
        }
    }
}

/// A menu item's click handler that runs `f` on the sidebar.
pub(super) fn on(
    sidebar: &gpui::WeakEntity<NavSidebar>,
    f: impl Fn(&mut NavSidebar, &mut Window, &mut Context<NavSidebar>) + 'static,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static {
    let sidebar = sidebar.clone();
    move |_, window, cx| {
        _ = sidebar.update(cx, |sidebar, cx| f(sidebar, window, cx));
    }
}

/// Keep the hover drawer open while the menu being built is up: the pointer
/// leaves the drawer for the menu.
pub(super) fn hold_while_open(
    sidebar: &gpui::WeakEntity<NavSidebar>,
    cx: &mut Context<ui::popup_menu::PopupMenu>,
) {
    _ = sidebar.update(cx, |sidebar, cx| sidebar.hold_open(true, cx));
    let sidebar = sidebar.clone();
    cx.subscribe_self(move |_, _: &gpui::DismissEvent, cx| {
        _ = sidebar.update(cx, |sidebar, cx| sidebar.hold_open(false, cx));
    })
    .detach();
}

pub(super) fn section_caption(text: &'static str, cx: &Context<NavSidebar>) -> impl IntoElement {
    div()
        .text_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(text.to_uppercase())
}

/// What follows the pointer while a row or rail icon is dragged: the dock's
/// own tab preview, so the drop targets treat it as a dragged tab.
pub(super) fn drag_preview(
    drag: &DragPanel,
    position: gpui::Point<gpui::Pixels>,
    _: &mut Window,
    cx: &mut gpui::App,
) -> gpui::Entity<DragPanel> {
    let drag = drag.clone().with_start_position(position);
    cx.new(|_| drag)
}

pub(super) fn unsaved_dot(color: Hsla) -> gpui::Div {
    div().size(px(6.)).flex_none().rounded_full().bg(color)
}
