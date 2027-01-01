//! The level editor's own menu strip (Edit / Create / Tools / View / Go /
//! Project).
//!
//! These sit in the level editor's top bar, separate from the app-wide menus in
//! the title bar. Adding a menu here is one more
//! [`EditorMenu`] in [`LevelEditorMenus::render`]; nothing in the app shell
//! needs to know about it.

use gpui::*;
use plugin_editor_api::{EditorMenu, EditorMenuStrip};
use rust_i18n::t;

use crate::ui::actions::{
    AddObjectOfType, ApplyLevelLayout, ConvertToOneFile, Copy, Cut, DeleteLevelLayout,
    DeleteObject, DropToFloor, DuplicateObject, FocusSelected, KeepPlayChanges, NewScene,
    OpenEnvironmentConfig, OpenHighResScreenshot, OpenScene, Paste, ResetLevelLayout,
    SaveLevelLayout, SaveScene, SaveSceneAs, SplitIntoRegions, ToggleBloom, ToggleBounds,
    ToggleCameraModeSelector, ToggleGrid, ToggleIsolation, ToggleLighting,
    TogglePerformanceOverlay, ToggleRealtime, ToggleViewportOptions, ToggleWireframe,
};
use crate::ui::panel::layout_presets::store;
use crate::LevelEditorState;

pub struct LevelEditorMenus;

impl LevelEditorMenus {
    pub fn render(state: &LevelEditorState) -> impl IntoElement {
        let selected = state.scene.selected_object().is_some();
        let saved = state.scene.current_scene.is_some();
        let split = state.scene.world_settings.is_split();
        EditorMenuStrip::new("level-editor-menus")
            .menu(
                EditorMenu::new(t!("LevelEditor.Menu.Edit"))
                    .undo_redo(
                        t!("LevelEditor.Menu.Undo"),
                        t!("LevelEditor.Menu.Redo"),
                        Some(state.scene.history().clone() as _),
                    )
                    .separator()
                    .action_if(t!("LevelEditor.Menu.Cut"), Cut, selected)
                    .action_if(t!("LevelEditor.Menu.Copy"), Copy, selected)
                    .action_if(
                        t!("LevelEditor.Menu.Paste"),
                        Paste,
                        crate::scene_edit::clipboard::has_content(),
                    )
                    .action_if(t!("LevelEditor.Menu.Duplicate"), DuplicateObject, selected)
                    .action_if(t!("LevelEditor.Menu.Delete"), DeleteObject, selected)
                    .action_if(t!("LevelEditor.Menu.DropToFloor"), DropToFloor, selected)
                    .separator()
                    .action_if(
                        t!("LevelEditor.Menu.KeepPlayChanges"),
                        KeepPlayChanges,
                        selected && state.scene.is_play_mode(),
                    ),
            )
            .menu(Self::create_menu())
            .menu(crate::extend::extend_tools_menu(
                EditorMenu::new(t!("LevelEditor.Menu.Tools"))
                    .action(
                        t!("LevelEditor.Menu.EnvironmentConfig"),
                        OpenEnvironmentConfig,
                    )
                    .action(
                        t!("LevelEditor.Menu.HighResScreenshot"),
                        OpenHighResScreenshot,
                    ),
            ))
            .menu(
                EditorMenu::new(t!("LevelEditor.Menu.View"))
                    .action(t!("LevelEditor.Menu.ToggleGrid"), ToggleGrid)
                    .action(t!("LevelEditor.Menu.ToggleWireframe"), ToggleWireframe)
                    .action(t!("LevelEditor.Menu.ToggleLighting"), ToggleLighting)
                    .action(t!("LevelEditor.Menu.ToggleBounds"), ToggleBounds)
                    .action(t!("LevelEditor.Menu.IsolateSelection"), ToggleIsolation)
                    .action(t!("LevelEditor.Menu.ToggleRealtime"), ToggleRealtime)
                    .action(t!("LevelEditor.Menu.ToggleBloom"), ToggleBloom)
                    .action(
                        t!("LevelEditor.Menu.PerformanceOverlay"),
                        TogglePerformanceOverlay,
                    )
                    .separator()
                    .action(
                        t!("LevelEditor.Menu.ViewportControls"),
                        ToggleViewportOptions,
                    )
                    .action(
                        t!("LevelEditor.Viewport.CameraControls"),
                        ToggleCameraModeSelector,
                    )
                    .separator()
                    .submenu(Self::layout_menu()),
            )
            .menu(EditorMenu::new(t!("LevelEditor.Menu.Go")).action_if(
                t!("LevelEditor.Menu.FocusSelected"),
                FocusSelected,
                selected,
            ))
            .menu(
                EditorMenu::new(t!("LevelEditor.Menu.Project"))
                    .action(t!("LevelEditor.Menu.NewScene"), NewScene)
                    .action(t!("LevelEditor.Menu.OpenScene"), OpenScene)
                    .separator()
                    .action(t!("LevelEditor.Menu.SaveScene"), SaveScene)
                    .action(t!("LevelEditor.Menu.SaveSceneAs"), SaveSceneAs)
                    .separator()
                    .action_if(
                        t!("LevelEditor.Menu.SplitIntoRegions"),
                        SplitIntoRegions,
                        saved && !split,
                    )
                    .action_if(
                        t!("LevelEditor.Menu.ConvertToOneFile"),
                        ConvertToOneFile,
                        saved && split,
                    ),
            )
    }

    /// The panel column's layouts: the default, the saved ones, and saving
    /// and deleting them.
    fn layout_menu() -> EditorMenu {
        let names = store::names();
        let mut menu = EditorMenu::new(t!("LevelEditor.Layouts.Menu"))
            .action(t!("LevelEditor.Layouts.Default"), ResetLevelLayout);
        for name in &names {
            menu = menu.action(name.clone(), ApplyLevelLayout { name: name.clone() });
        }
        menu = menu
            .separator()
            .action(t!("LevelEditor.Layouts.SaveCurrent"), SaveLevelLayout);
        if !names.is_empty() {
            let mut delete = EditorMenu::new(t!("LevelEditor.Layouts.Delete"));
            for name in names {
                delete = delete.action(name.clone(), DeleteLevelLayout { name });
            }
            menu = menu.submenu(delete);
        }
        menu
    }

    /// Create: the registered create entries (the shell's objects, the
    /// plugins' lights, meshes and environment), each added at the origin as
    /// one undo step and selected.
    fn create_menu() -> EditorMenu {
        let mut menu = EditorMenu::new(t!("LevelEditor.Menu.Create"));
        let mut last_group = None;
        for entry in crate::extend::create_entries() {
            let Some(label) = entry.menu_label else {
                continue;
            };
            // Separators between objects, lights, meshes and environment
            // (each a hundred of `order`).
            let this_group = entry.order.div_euclid(100);
            if last_group.is_some_and(|last| last != this_group) {
                menu = menu.separator();
            }
            last_group = Some(this_group);
            menu = menu.action(
                label(),
                AddObjectOfType {
                    object_type: entry.id.to_string(),
                    world_position: None,
                },
            );
        }
        menu
    }
}
