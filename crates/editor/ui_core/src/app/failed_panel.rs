//! Keeps the editor usable when one of its optional panels cannot be built: the
//! panel's place says so, and the rest opens as usual.

use std::sync::Arc;

use gpui::{
    App, AppContext as _, Context, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    SharedString, Window,
};
use rust_i18n::t;
use ui::dock::{Panel, PanelEvent, PanelState, PanelView};
use ui::IconName;

/// Stands in for a panel whose constructor panicked. It keeps the panel's name,
/// so a saved layout puts the real panel back on the next start.
pub(super) struct FailedPanel {
    name: &'static str,
    title: SharedString,
    focus: FocusHandle,
}

impl EventEmitter<PanelEvent> for FailedPanel {}

impl Focusable for FailedPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for FailedPanel {
    fn panel_name(&self) -> &'static str {
        self.name
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.title.clone())
    }

    fn dump(&self, _: &App) -> PanelState {
        PanelState {
            panel_name: self.name.to_string(),
            ..Default::default()
        }
    }
}

impl Render for FailedPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ui_common::chrome::empty_state(
            IconName::TriangleAlert,
            t!("FailedPanel.Title", name = self.title.clone()).to_string(),
            t!("FailedPanel.Next").to_string(),
            cx,
        )
    }
}

/// Builds the panel `name` (shown as `title`), or a [`FailedPanel`] in its place
/// if building it panics. The panic is logged and saved as a survived one.
pub(super) fn build_or_placeholder<T: Panel>(
    name: &'static str,
    title: &'static str,
    cx: &mut App,
    build: impl FnOnce(&mut Context<T>) -> T,
) -> Arc<dyn PanelView> {
    match cx.catch_panic(|cx| cx.new(build)) {
        Ok(panel) => Arc::new(panel),
        Err(_) => {
            editor_task_queue::report_survived_panic(&format!(
                "building the {title} panel panicked"
            ));
            Arc::new(cx.new(|cx| FailedPanel {
                name,
                title: title.into(),
                focus: cx.focus_handle(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, TestAppContext};

    #[gpui::test]
    fn a_panel_that_cannot_be_built_leaves_a_placeholder(cx: &mut TestAppContext) {
        cx.update(ui::init);
        let panel = cx.update(|cx| {
            build_or_placeholder::<FailedPanel>("Level Editor", "Level Editor", cx, |cx| {
                let inner = cx.new(|_| 0u32);
                inner.update(cx, |_, _| panic!("no viewport"))
            })
        });
        cx.update(|cx| {
            assert_eq!(panel.panel_name(cx), "Level Editor");
            assert!(panel.view().downcast::<FailedPanel>().is_ok());
        });
    }
}
