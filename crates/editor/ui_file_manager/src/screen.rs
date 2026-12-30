//! File Manager Window - Standalone file browser and manager
//! Similar to the drawer but in a separate window

use gpui::*;
use ui::{drawer_window_entity, Root};

use crate::{FileManagerDrawer, FileSelected};

pub struct FileManagerWindow {
    file_manager: Entity<FileManagerDrawer>,
    title: SharedString,
    // Note: Direct parent reference removed to improve decoupling.
    // Use event emitter pattern instead when parent communication is needed.
    // parent_app: Entity<PulsarApp>,
}

impl FileManagerWindow {
    pub fn new(
        file_manager: Entity<FileManagerDrawer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_title(file_manager, "Window.Title.FileManager".into(), window, cx)
    }

    pub(crate) fn with_title(
        file_manager: Entity<FileManagerDrawer>,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Subscribe to file selected events and forward them to parent window
        cx.subscribe_in(&file_manager, window, Self::on_file_selected)
            .detach();

        Self {
            file_manager,
            title,
        }
    }

    pub fn file_manager(&self) -> &Entity<FileManagerDrawer> {
        &self.file_manager
    }

    fn on_file_selected(
        &mut self,
        _drawer: &Entity<FileManagerDrawer>,
        event: &FileSelected,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Emit event for parent to handle
        cx.emit(event.clone());
    }
}

impl EventEmitter<FileSelected> for FileManagerWindow {}

impl Render for FileManagerWindow {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        // This window's root draws no dialogs or notifications by itself,
        // and the drawer asks before some deletes.
        let modals = Root::render_modal_layer(window, cx).map(IntoElement::into_any_element);
        let notices =
            Root::render_notification_layer(window, cx).map(IntoElement::into_any_element);
        div()
            .size_full()
            .child(drawer_window_entity(
                self.title.clone(),
                self.file_manager.clone(),
                cx,
            ))
            .children(modals)
            .children(notices)
    }
}

impl window_manager::PulsarWindow for FileManagerWindow {
    type Params = gpui::Entity<FileManagerDrawer>;

    fn window_name() -> &'static str {
        "FileManagerWindow"
    }

    fn window_options(_: &gpui::Entity<FileManagerDrawer>) -> gpui::WindowOptions {
        window_manager::default_window_options(900.0, 600.0)
    }

    fn build(
        params: gpui::Entity<FileManagerDrawer>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> gpui::Entity<Self> {
        cx.new(|cx| FileManagerWindow::new(params, window, cx))
    }
}
