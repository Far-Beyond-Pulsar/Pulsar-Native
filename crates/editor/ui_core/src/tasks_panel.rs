use gpui::{div, prelude::*, AnyElement, AnyView, App, Window};

/// The host supplies the Tasks view so the editor shell can embed it without
/// depending on the log viewer tool. Each sidebar caches its own instance.
#[derive(Clone, Copy)]
struct TasksPanelFactory(fn(&mut Window, &mut App) -> AnyView);

impl gpui::Global for TasksPanelFactory {}

pub fn register_tasks_panel(factory: fn(&mut Window, &mut App) -> AnyView, cx: &mut App) {
    cx.set_global(TasksPanelFactory(factory));
}

pub(crate) fn render(view: &mut Option<AnyView>, window: &mut Window, cx: &mut App) -> AnyElement {
    if view.is_none() {
        let Some(factory) = cx.try_global::<TasksPanelFactory>().copied() else {
            return ui::empty::Empty::new()
                .size_full()
                .child(
                    div()
                        .debug_selector(|| "nav-tasks-unavailable".into())
                        .child("Tasks are unavailable in this editor."),
                )
                .into_any_element();
        };
        *view = Some((factory.0)(window, cx));
    }
    div().size_full().children(view.clone()).into_any_element()
}
