//! Startup after the init graph: the GPUI application and its device
//! options, the hardware summary, the UI crates' initialization and opening
//! the project the process was launched for.

/// The GPUI application configured from the renderer settings, with the
/// wgpu backends it was asked to use (the loading screen reports them).
///
/// Where the settings ask for a backend that is dangerous on this computer, the
/// person is asked first; nobody answers a `scripted` run, so it gets the safe one.
///
/// Ends the editor, with a message that says why, when there is no GPU to draw
/// with: no window would open.
#[expect(
    clippy::print_stderr,
    reason = "no dialog can be shown, so only a terminal can be told"
)]
pub(crate) fn build_gpui_application(
    context: &engine_state::EngineContext,
    scripted: bool,
) -> (gpui::Application, wgpu::Backends) {
    // This machine's editor: its device is made now, before any project is
    // open, so it reads the editor's own device settings; a built game's comes
    // from its project (`DevicePolicy::project`).
    use engine_state::settings::DevicePolicy;
    let policy = DevicePolicy::editor();
    let choice = policy.choose_backends(|advice| crate::gpu_policy::insists(advice, scripted));
    let renderer_backends = choice.backends;
    // The Problems panel says so (`ui_core`'s device findings).
    (context.store.get_or_init::<engine_state::LaunchContext>()).update(|launch| {
        launch.missing_backend = choice.missing;
        launch.against_advice = choice.against_advice;
    });

    let gpui_app = gpui::Application::with_wgpu_options(gpui::WgpuOptions {
        additional_features: wgpu::Features::VERTEX_WRITABLE_STORAGE,
        // Texture compression is the engine's to ask for, in the device factory below.
        optional_features: wgpu::Features::empty(),
        desired_maximum_frame_latency: policy.max_frame_latency,
        backends: renderer_backends,
        power_preference: policy.power_preference(),
        // Ray queries are the engine's to ask for, in the device factory below.
        hardware_ray_queries: false,
        preferred_backends: wgpu::Backends::empty(),
        // A headset needs the GPU made through OpenXR, which happens only
        // while a VR runtime is running; otherwise the device is made below.
        gpu_factory: pulsar_vr_runtime::gpu_factory(
            renderer_backends.contains(wgpu::Backends::VULKAN),
        ),
        // The window's device is the engine's (`RenderRuntimes::offer_device`): request it with
        // Helio's features and limits on top of the window's own.
        device_factory: Some(std::sync::Arc::new(move |adapter, descriptor| {
            engine_backend::services::render_runtimes::request_engine_device(
                adapter, descriptor, &policy,
            )
            .map_err(anyhow::Error::from)
        })),
    })
    .with_assets(crate::Assets);

    if let Some(reason) = gpui_app.gpu_error() {
        tracing::error!("The editor cannot start: {reason}");
        let request = no_gpu_message(&reason);
        if pulsar_dialog_protocol::client::is_unavailable(&pulsar_dialog_protocol::client::show(
            &request,
        )) {
            eprintln!("{}\n\n{}\n\n{reason}", request.title, request.message);
        }
        // Refusing to start is not a crash.
        engine_fs::crash_reports::finish();
        std::process::exit(1);
    }

    (gpui_app, renderer_backends)
}

fn no_gpu_message(reason: &str) -> pulsar_dialog_protocol::DialogRequest {
    use pulsar_dialog_protocol::{ButtonKind, DialogButton, DialogRequest, Severity};
    DialogRequest::new(
        "Pulsar Cannot Start",
        format!(
            "Pulsar cannot draw with this computer's graphics card. {}",
            engine_backend::services::render_runtimes::no_gpu_advice()
        ),
    )
    .severity(Severity::Error)
    .button(
        DialogButton::new("quit", "Quit")
            .kind(ButtonKind::Primary)
            .default()
            .cancel(),
    )
    .detail(format!("Reason: {reason}"))
}

/// The other graphics backends this machine offers, as (label, preference)
/// pairs, so the loading screen can suggest them when Vulkan is in use.
fn backend_alternatives(renderer_backends: wgpu::Backends) -> Vec<(String, String)> {
    if renderer_backends != wgpu::Backends::VULKAN {
        return Vec::new();
    }
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: engine_state::settings::any_backends(),
        flags: wgpu::InstanceFlags::default(),
        backend_options: wgpu::BackendOptions::default(),
        memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
        display: None,
    });
    let adapters = futures::executor::block_on(
        instance.enumerate_adapters(engine_state::settings::any_backends()),
    );
    let mut seen = std::collections::HashSet::new();
    adapters
        .into_iter()
        .filter_map(|adapter| {
            let (label, preference) = match adapter.get_info().backend {
                wgpu::Backend::Dx12 => ("Direct3D 12", "dx12"),
                wgpu::Backend::Metal => ("Metal", "metal"),
                wgpu::Backend::Gl => ("OpenGL", "gl"),
                _ => return None,
            };
            seen.insert(preference)
                .then(|| (label.to_owned(), preference.to_owned()))
        })
        .collect()
}

/// The hardware summary the loading screen shows.
///
/// Reuses the system snapshot already used by Mission Control so startup
/// compatibility checks and the diagnostics panel report the same device.
pub(crate) fn gather_hardware_profile(
    renderer_backends: wgpu::Backends,
) -> ui_loading_screen::HardwareProfile {
    let system_info = ui_log_viewer::SystemInfo::gather();
    let backend_alternatives = backend_alternatives(renderer_backends);
    ui_loading_screen::HardwareProfile {
        backend: if renderer_backends == wgpu::Backends::VULKAN {
            "Vulkan".to_owned()
        } else {
            format!("{renderer_backends:?}")
        },
        backend_alternatives,
        manufacturer: system_info.gpu_vendor,
        gpu_brand: system_info.gpu_name,
        driver: system_info.gpu_driver_version,
        os: format!("{} {}", system_info.os_name, system_info.os_version),
        arch: std::env::consts::ARCH.to_owned(),
    }
}

/// Loads the face of numbers and code (`ui_common::tokens::MONO`), which the
/// engine brings: without it that text falls back to a proportional face on a
/// machine that has not installed it.
fn load_fonts(cx: &mut gpui::App) {
    let Some(font) = crate::Assets::get(MONO_FONT) else {
        tracing::warn!("the engine has no {MONO_FONT}");
        return;
    };
    if let Err(error) = cx.text_system().add_fonts(vec![font.data]) {
        tracing::warn!("{MONO_FONT} did not load: {error}");
    }
}

pub(crate) const MONO_FONT: &str = "fonts/JetBrainsMono-Regular.ttf";

/// Install the UI globals and initialize the UI crates, in dependency order.
pub(crate) fn init_ui_stack(cx: &mut gpui::App) {
    // Installed before any init: window crates self-register into
    // WindowRegistry during their own init (e.g. SettingsWindow::init).
    {
        use window_manager::{WindowManager, WindowRegistry};
        cx.set_global(WindowManager::new());
        cx.set_global(WindowRegistry::new());
    }

    let t = std::time::Instant::now();
    ui::init(cx);
    load_fonts(cx);
    tracing::info!("[GPUI startup] ui::init {}ms", t.elapsed().as_millis());

    let t = std::time::Instant::now();
    ui::themes::init(cx);
    apply_appearance_settings(cx);
    tracing::info!(
        "[GPUI startup] ui::themes::init {}ms",
        t.elapsed().as_millis()
    );

    let t = std::time::Instant::now();
    ui_core::init(cx);
    tracing::info!("[GPUI startup] ui_core::init {}ms", t.elapsed().as_millis());

    // The MCP server host: the UI-thread bridge, the existing AI tools as MCP tools, and the
    // settings watcher that starts the server when Editor Settings turn it on.
    ui_mcp::init(cx);

    // Runs every inventory::submit! registrant from all linked crates automatically.
    let t = std::time::Instant::now();
    window_manager::register_all_windows(cx);
    tracing::info!(
        "[GPUI startup] register_all_windows {}ms",
        t.elapsed().as_millis()
    );
}

/// Apply the editor's appearance settings (theme and color-blind mode, font
/// size, corner radius, scrollbars) to the global theme.
fn apply_appearance_settings(cx: &mut gpui::App) {
    ui_common::appearance::init(cx);
}

/// Open the project the process was launched for: the one from a `pulsar://`
/// URI, else `--project-path`; quit when neither names a usable directory.
pub(crate) fn open_startup_project(
    uri_path: Option<std::path::PathBuf>,
    project_path: Option<std::path::PathBuf>,
    hardware_profile: &ui_loading_screen::HardwareProfile,
    skip_notice: bool,
    cx: &mut gpui::App,
) {
    if let Some(path) = uri_path {
        tracing::info!("Opening project splash from URI: {}", path.display());
        open_via_loading_screen(path, hardware_profile, skip_notice, cx);
        return;
    }
    let Some(path) = project_path else {
        tracing::warn!("No project specified. Pass one with --project-path <PROJECT_PATH> or launch via Pulsar Hub.");
        cx.quit();
        return;
    };
    // Asking whether the folder is there reads the disk (slow on a network
    // drive): not on the UI thread.
    let looked = cx.background_executor().spawn({
        let path = path.clone();
        async move {
            let description = editor_task_queue::TaskDescription::foreground(
                "Find the project folder",
                "project",
            );
            editor_task_queue::scope(description, |_| {
                Ok::<_, String>((
                    engine_fs::virtual_fs::is_dir(&path),
                    engine_fs::virtual_fs::exists(&path).unwrap_or(false),
                ))
            })
        }
    });
    let hardware_profile = hardware_profile.clone();
    cx.spawn(async move |cx| {
        let found = looked.await;
        cx.update(|cx| match found {
            Ok((true, _)) => {
                tracing::info!("Opening project from --project-path: {}", path.display());
                open_via_loading_screen(path, &hardware_profile, skip_notice, cx);
            }
            Ok((false, true)) => {
                tracing::error!("Project path is not a directory: {}", path.display());
                cx.quit();
            }
            _ => {
                tracing::error!("Project path does not exist: {}", path.display());
                cx.quit();
            }
        });
    })
    .detach();
}

// Open a project through the loading-screen splash, then transition to the editor.
///
/// Single canonical path for opening an editor window — URI-launch and entry-screen
/// project-open both go through here.
fn open_via_loading_screen(
    path: std::path::PathBuf,
    hardware_profile: &ui_loading_screen::HardwareProfile,
    skip_notice: bool,
    cx: &mut gpui::App,
) {
    use ui_common::PulsarWindowExt as _;
    let on_complete: std::sync::Arc<dyn Fn(std::path::PathBuf, &mut gpui::App) + Send + Sync> =
        std::sync::Arc::new(|path, cx| {
            ui_core::PulsarRoot::open(path, cx);
        });
    ui_loading_screen::open_before_loading(
        path,
        on_complete,
        hardware_profile.clone(),
        env!("CARGO_PKG_VERSION"),
        skip_notice,
        cx,
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_message_without_a_gpu_names_the_reason_and_what_to_do() {
        let request = super::no_gpu_message("Old Card lacks PRIMITIVE_INDEX");
        assert!((request.detail.as_deref()).is_some_and(|detail| detail.contains("Old Card")));
        assert!(request.message.contains("Install the newest"));
        assert_eq!(
            request.default_button().map(|b| b.id).as_deref(),
            Some("quit")
        );
    }
}
