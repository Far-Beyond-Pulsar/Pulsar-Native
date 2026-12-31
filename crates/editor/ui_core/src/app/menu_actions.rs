//! Handlers for the global app-menu actions (View / Go / Search / Project /
//! Tools), and the Assets actions editors' own menus dispatch.
//!
//! The menus themselves live in `ui_common::menu`, which cannot see the app;
//! each action is handled here by calling the same methods the keyboard
//! shortcuts and toolbar already use, so a menu entry is never a second
//! implementation.

use gpui::{px, Context, InteractiveElement, Window};
use rust_i18n::t;
#[cfg(windows)]
use std::os::windows::process::CommandExt as _;
use std::path::PathBuf;
use std::process::Command;
use ui::{notification::Notification, ActiveTheme as _, ContextModal as _, Theme};
use ui_common::menu;

use crate::actions::ToggleCommandPalette;

use super::PulsarApp;

/// Smallest / largest UI font size the zoom commands reach, in logical pixels.
const MIN_FONT: f32 = 10.0;
const MAX_FONT: f32 = 24.0;
const DEFAULT_FONT: f32 = 14.0;

const RELEASES_URL: &str = "https://github.com/Far-Beyond-Pulsar/Pulsar-Native/releases";

impl PulsarApp {
    /// Attach the global-menu action handlers to `element`.
    pub(super) fn with_menu_actions<E: InteractiveElement>(
        element: E,
        cx: &mut Context<Self>,
    ) -> E {
        let element = Self::with_window_menu_actions(element, cx);
        element
            // File
            .on_action(cx.listener(|this, _: &menu::OpenFolder, window, cx| {
                this.open_project_folder(window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::OpenRecent, window, cx| {
                this.toggle_project_switcher(window, cx)
            }))
            // Help
            .on_action(cx.listener(|_, _: &menu::ReportIssue, _, cx| {
                cx.open_url(super::findings::NEW_ISSUE_URL)
            }))
            .on_action(cx.listener(|_, _: &menu::ViewLogs, _, cx| {
                match std::env::var_os("PULSAR_ENGINE_LOG_FILE") {
                    Some(log) => cx.reveal_path(std::path::Path::new(&log)),
                    None => tracing::warn!("This editor writes no log file"),
                }
            }))
            .on_action(cx.listener(|_, _: &menu::ReleaseNotes, _, cx| cx.open_url(RELEASES_URL)))
            // View
            .on_action(cx.listener(|this, _: &menu::ToggleExplorer, window, cx| {
                this.toggle_drawer(window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::ToggleProblems, window, cx| {
                this.toggle_problems(window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::ShowAgentChat, window, cx| {
                this.toggle_agent_chat(window, cx)
            }))
            .on_action(
                cx.listener(|_, _: &menu::ToggleFullscreen, window, _| window.toggle_fullscreen()),
            )
            .on_action(
                cx.listener(|_, _: &menu::ZoomIn, window, cx| Self::zoom_ui(1.0, window, cx)),
            )
            .on_action(
                cx.listener(|_, _: &menu::ZoomOut, window, cx| Self::zoom_ui(-1.0, window, cx)),
            )
            .on_action(cx.listener(|_, _: &menu::ResetZoom, window, cx| {
                Theme::global_mut(cx).font_size = px(DEFAULT_FONT);
                if let Err(error) = engine_state::GlobalSettings::new().set_and_save(
                    "appearance",
                    "font_size",
                    engine_state::ConfigValue::Int(DEFAULT_FONT as i64),
                ) {
                    tracing::warn!(%error, "Could not persist appearance font size");
                }
                window.refresh();
            }))
            // View / Go / Search: one palette serves them all
            .on_action(cx.listener(|this, _: &menu::CommandPalette, window, cx| {
                this.on_toggle_command_palette(&ToggleCommandPalette, window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::GoToFile, window, cx| {
                this.on_toggle_command_palette(&ToggleCommandPalette, window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::QuickOpen, window, cx| {
                this.on_toggle_command_palette(&ToggleCommandPalette, window, cx)
            }))
            // Project
            .on_action(cx.listener(|_, _: &menu::ProjectSettings, _, cx| {
                use gpui::UpdateGlobal as _;
                window_manager::WindowRegistry::update_global(cx, |reg, cx| {
                    reg.open("ProjectSettingsWindow", cx)
                });
            }))
            .on_action(cx.listener(|this, _: &menu::OpenCargoToml, window, cx| {
                if let Some(root) = this.state.project_path.clone() {
                    this.open_path(root.join("Cargo.toml"), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &menu::RevealProjectFolder, _, cx| {
                if let Some(root) = this.state.project_path.as_deref() {
                    cx.reveal_path(root);
                }
            }))
            // Assets (dispatched from editors' own Assets menus)
            .on_action(cx.listener(|this, action: &menu::NewAsset, window, cx| {
                this.new_asset(&action.file_type_id, window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::ImportAssets, window, cx| {
                this.import_assets(window, cx)
            }))
            .on_action(cx.listener(|_, _: &menu::OpenSketchfabViewer, _, cx| {
                use gpui::UpdateGlobal as _;
                window_manager::WindowRegistry::update_global(cx, |registry, cx| {
                    registry.open("FabSearchWindow", cx)
                });
            }))
            // Tools
            .on_action(
                cx.listener(|this, action: &menu::OpenEditorTool, window, cx| {
                    this.toggle_editor_tool(&action.id, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &menu::ShowTypeDebugger, window, cx| {
                this.toggle_type_debugger(window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::ToggleNetwork, window, cx| {
                this.toggle_multiplayer(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &menu::DevOpenEngineSource, window, cx| {
                    let Some(source_root) = source_build_root() else {
                        return;
                    };
                    let engine_entry = source_root.join("crates/core/engine/src/main.rs");
                    if engine_source_entry_exists(&engine_entry) {
                        this.open_path_with_project_root(engine_entry, source_root, window, cx);
                    } else {
                        tracing::error!(?source_root, "Engine source entry point was not found");
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &menu::DevBootstrapEngine, window, cx| {
                    let Some(source_root) = source_build_root() else {
                        return;
                    };
                    // It quits the editor: unsaved work goes with it.
                    this.quit_after_asking(window, cx, move |_, cx| {
                        if let Err(error) = start_engine_bootstrap_sidecar(&source_root) {
                            tracing::error!(%error, "Could not start engine bootstrap sidecar");
                            return;
                        }
                        cx.quit();
                    });
                }),
            )
    }

    /// The Pulsar and Window menus: the program and this window.
    fn with_window_menu_actions<E: InteractiveElement>(element: E, cx: &mut Context<Self>) -> E {
        element
            .on_action(cx.listener(|this, _: &menu::QuitApp, window, cx| {
                this.quit_after_asking(window, cx, |_, cx| cx.quit())
            }))
            .on_action(cx.listener(|_, _: &menu::CloseWindow, window, cx| {
                // Its guards may ask this view, which is in use until later.
                window.defer(cx, ui_common::close_hooks::close_window)
            }))
            .on_action(cx.listener(|_, _: &menu::Minimize, window, _| window.minimize_window()))
            .on_action(cx.listener(|_, _: &menu::Zoom, window, _| window.zoom_window()))
            // macOS only: elsewhere the menus do not offer them.
            .on_action(cx.listener(|_, _: &menu::Hide, _, cx| cx.hide()))
            .on_action(cx.listener(|_, _: &menu::HideOthers, _, cx| cx.hide_other_apps()))
            .on_action(cx.listener(|_, _: &menu::ShowAll, _, cx| cx.unhide_other_apps()))
            .on_action(cx.listener(|_, _: &menu::BringAllToFront, _, cx| cx.activate(true)))
    }

    /// Pick the folder of a project and open it.
    fn open_project_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use ui_common::file_picker::{pick, Options, Scope, Selection};
        let options = Options::new(Scope::Unsandboxed, Selection::Folders);
        let picked = pick(&t!("Menu.File.OpenFolder"), options, cx);
        cx.spawn_in(window, async move |this, cx| {
            let Some(folder) = picked.await.and_then(|paths| paths.into_iter().next()) else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                if is_project(&folder) {
                    this.open_other_project(folder, window, cx);
                } else {
                    let message = t!("Notification.Message.NotAProject").to_string();
                    window.push_notification(Notification::error(message), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Create an asset of a registered file type in the file manager's
    /// folder, showing the file manager so the new file is in view.
    fn new_asset(&mut self, file_type_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let created = self.state.file_manager_drawer.update(cx, |drawer, cx| {
            drawer.create_asset_of_type(file_type_id, cx)
        });
        if created {
            self.open_drawer(window, cx);
        } else {
            tracing::warn!(file_type_id, "No registered file type to create");
        }
    }

    /// Pick files and copy them into the file manager's folder; source
    /// models among them are offered for import.
    fn import_assets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use ui_common::file_picker::{pick, Options, Scope, Selection};
        let mut options = Options::new(Scope::Unsandboxed, Selection::Files(Vec::new()));
        options.start_directory = self.state.project_path.clone();
        options.multiple = true;
        let picked = pick("Import", options, cx);
        cx.spawn_in(window, async move |this, cx| {
            let Some(paths) = picked.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.state
                    .file_manager_drawer
                    .update(cx, |drawer, cx| drawer.import_files(&paths, window, cx));
                this.open_drawer(window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Change the UI font size by `delta` px, within sensible limits.
    fn zoom_ui(delta: f32, window: &mut Window, cx: &mut Context<Self>) {
        let current = f32::from(cx.theme().font_size);
        let next = (current + delta).clamp(MIN_FONT, MAX_FONT);
        Theme::global_mut(cx).font_size = px(next);
        if let Err(error) = engine_state::GlobalSettings::new().set_and_save(
            "appearance",
            "font_size",
            engine_state::ConfigValue::Int(next.round() as i64),
        ) {
            tracing::warn!(%error, "Could not persist appearance font size");
        }
        window.refresh();
    }
}

fn is_project(folder: &std::path::Path) -> bool {
    engine_fs::virtual_fs::exists(&folder.join("Pulsar.toml")).unwrap_or(false)
}

fn source_build_root() -> Option<PathBuf> {
    engine_state::EngineContext::global().and_then(|ctx| {
        let dev_context = ctx.store.get_or_init::<engine_state::DevContext>();
        let dev = dev_context.read();
        dev.is_source_build
            .then(|| dev.source_path.clone())
            .flatten()
    })
}

// Allowed std::fs: checks the engine's own source checkout on this machine,
// which is outside any project.
#[expect(clippy::disallowed_methods)]
fn engine_source_entry_exists(entry: &std::path::Path) -> bool {
    entry.is_file()
}

// Allowed std::fs: OS process plumbing. Copies the running executable into the
// temp dir so the sidecar can replace it, and removes that copy on failure.
#[expect(clippy::disallowed_methods)]
fn start_engine_bootstrap_sidecar(workspace: &std::path::Path) -> std::io::Result<()> {
    const SIDECAR_ARG: &str = "--pulsar-bootstrap-sidecar-run";

    let executable = std::env::current_exe()?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let sidecar = std::env::temp_dir().join(format!(
        "pulsar-bootstrap-{}-{timestamp}{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    std::fs::copy(&executable, &sidecar)?;
    let working_directory = std::env::current_dir().unwrap_or_else(|_| workspace.to_path_buf());
    let mut command = Command::new(&sidecar);
    command
        .arg(SIDECAR_ARG)
        .arg(std::process::id().to_string())
        .arg(workspace)
        .arg(&executable)
        .arg(working_directory);
    command.args(std::env::args_os().skip(1));
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    match command.spawn() {
        Ok(_) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(sidecar);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    /// Everything the main menus offer is handled in one of these files. Looks
    /// at their text: the handlers hang on the drawn window, which needs a GPU.
    #[test]
    fn every_menu_item_has_a_handler() {
        let handlers = [
            include_str!("menu_actions.rs"),
            include_str!("render.rs"),
            include_str!("mod.rs"),
            include_str!("../lib.rs"),
        ];
        let offered = ui_common::menu::offered_actions();
        assert!(offered.contains(&"menu::QuitApp"), "{offered:?}");
        let unhandled: Vec<_> = offered
            .into_iter()
            .filter(|action| {
                let name = action.trim_start_matches("menu::");
                let takes = [format!("&menu::{name},"), format!("&{name},")];
                let takes_path = format!("menu::{name}>");
                !handlers.iter().any(|text| {
                    takes.iter().any(|takes| text.contains(takes)) || text.contains(&takes_path)
                })
            })
            .collect();
        assert!(unhandled.is_empty(), "no code handles {unhandled:?}");
    }

    #[test]
    fn only_a_folder_with_a_project_file_is_a_project() {
        let folder = tempfile::tempdir().unwrap();
        assert!(!super::is_project(folder.path()));
        engine_fs::virtual_fs::save_file(&folder.path().join("Pulsar.toml"), b"").unwrap();
        assert!(super::is_project(folder.path()));
    }
}
