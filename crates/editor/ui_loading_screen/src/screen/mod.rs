//! The loading screen (`LoadingScreen`): shows the progress of the startup tasks
//! (`LoadingTask`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::*;

use crate::recent_projects::update_recent_projects;
use crate::tasks::{LoadingEvent, LoadingTask, TaskStatus};

mod components;
use components::*;

const MIN_DISPLAY_DURATION: Duration = Duration::from_secs(2);

pub struct LoadingScreen {
    project_name: String,
    project_path: PathBuf,
    /// This load's steps ([`crate::tasks::tasks`]).
    tasks: Arc<Vec<LoadingTask>>,
    statuses: Vec<TaskStatus>,
    progress: f32,
    message: String,
    all_done: bool,
    opened_editor: bool,
    anim_tick: u32,
    created_at: std::time::Instant,
    on_complete: Arc<dyn Fn(PathBuf, &mut App) + Send + Sync>,
    splash: Option<Arc<RenderImage>>,
    credits: Option<ui_common::credits::Credits>,
    rx: std::sync::mpsc::Receiver<LoadingEvent>,
    running_since: Option<Instant>,
    /// Plugins being installed on this thread, one per frame, once their
    /// libraries are prepared. See [`LoadingScreen::step_plugin_install`].
    plugin_install: Option<PluginInstall>,
}

impl LoadingScreen {
    pub fn new_with_on_complete(
        project_path: PathBuf,
        on_complete: Arc<dyn Fn(PathBuf, &mut App) + Send + Sync>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Self {
        let project_name = project_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Unnamed Project")
            .to_string();

        let (tx, rx) = std::sync::mpsc::channel::<LoadingEvent>();
        let tasks = Arc::new(crate::tasks::tasks());
        let n = tasks.len();

        let project_path_for_thread = project_path.clone();
        let tasks_for_thread = Arc::clone(&tasks);
        editor_task_queue::spawn_named(
            editor_task_queue::ThreadSpec::new(
                "ui loading screen: new with on complete",
                editor_task_queue::ThreadRole::Io,
            )
            .owner("ui_loading_screen"),
            move || {
                let project = project_path_for_thread.as_path();
                let credits = ui_common::credits::Credits::read(Some(project));
                let _ = tx.send(LoadingEvent::Credits(credits));
                for (idx, task) in tasks_for_thread.iter().enumerate() {
                    let label = &task.label;
                    let result = task.run(project);
                    tracing::info!(
                        "[Loading] {:>3}ms  {}{}",
                        result.elapsed.as_millis(),
                        label,
                        result
                            .detail
                            .as_deref()
                            .map(|d| format!(" — {d}"))
                            .unwrap_or_default(),
                    );
                    if tx
                        .send(LoadingEvent::TaskDone {
                            idx,
                            elapsed: result.elapsed,
                            detail: result.detail,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            },
        );

        let mut statuses = vec![TaskStatus::Pending; n];
        statuses[0] = TaskStatus::Running;

        Self {
            project_name,
            project_path,
            statuses,
            progress: 0.0,
            message: tasks[0].label.clone(),
            tasks,
            all_done: false,
            opened_editor: false,
            anim_tick: 0,
            created_at: Instant::now(),
            running_since: Some(Instant::now()),
            on_complete,
            splash: splash_handle(),
            credits: None,
            rx,
            plugin_install: None,
        }
    }

    fn advance(&mut self, idx: usize, elapsed: Duration, _detail: Option<String>) {
        if idx < self.statuses.len() {
            self.statuses[idx] = TaskStatus::Done(elapsed);
        }
        let next = idx + 1;
        if next < self.statuses.len() {
            self.statuses[next] = TaskStatus::Running;
            self.running_since = Some(Instant::now());
            self.message = self.tasks[next].label.clone();
        } else {
            self.running_since = None;
            let total_ms: u128 = self
                .statuses
                .iter()
                .map(|s| match s {
                    TaskStatus::Done(d) => d.as_millis(),
                    _ => 0,
                })
                .sum();
            self.message = format!("Ready! ({total_ms}ms total)");
            self.all_done = true;
        }
        self.progress = (idx + 1) as f32 / self.tasks.len() as f32;
    }
}

impl Render for LoadingScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                LoadingEvent::Credits(credits) => self.credits = Some(credits),
                LoadingEvent::TaskDone {
                    idx,
                    elapsed,
                    detail,
                } => {
                    self.advance(idx, elapsed, detail);
                    if idx == PREPARE_PLUGINS_TASK {
                        self.begin_plugin_install();
                    }
                }
            }
            cx.notify();
        }
        self.step_plugin_install(cx);

        if !self.all_done {
            self.anim_tick = self.anim_tick.wrapping_add(1);
            window.request_animation_frame();
        }

        if self.all_done && !self.opened_editor {
            let elapsed = self.created_at.elapsed();
            if elapsed < MIN_DISPLAY_DURATION || self.plugin_install.is_some() {
                window.request_animation_frame();
            } else {
                self.opened_editor = true;
                // Reads and rewrites a file in the app data (and probes `.git`):
                // a task, not the UI thread.
                let recent = self.project_path.clone();
                editor_task_queue::global().submit(
                    editor_task_queue::TaskDescription::new(
                        "Update recent projects",
                        "project",
                        editor_task_queue::TaskDuration::Short,
                    ),
                    move |ctx| {
                        ctx.set_phase("Writing recent_projects.json");
                        update_recent_projects(&recent);
                        Ok::<(), String>(())
                    },
                );
                let path = self.project_path.clone();
                let on_complete = self.on_complete.clone();
                let handle = window.window_handle();
                cx.defer(move |cx| {
                    on_complete(path, cx);
                    let _ = cx.update_window(handle, |_, window, _| window.remove_window());
                });
            }
        }

        let running_elapsed = self.running_since.map(|t| t.elapsed());

        div()
            .id("loading-root")
            .size_full()
            .relative()
            .bg(gpui::black())
            .children(splash_background(&self.splash))
            .child(vignette_overlay())
            .child(top_tint())
            .children(self.credits.as_ref().map(|credits| {
                let color = gpui::white().opacity(0.75);
                div()
                    .absolute()
                    .top(px(24.0))
                    .right(px(32.0))
                    .w(px(340.0))
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(12.0))
                    .child(credits.logos(64.0, color))
                    .child(credits.texts(color).text_right())
            }))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .w_full()
                            .px(px(32.0))
                            .pt(px(24.0))
                            .pb(px(0.0))
                            .gap(px(16.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_end()
                                    .justify_between()
                                    .w_full()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .text_2xl()
                                                    .font_weight(FontWeight::EXTRA_BOLD)
                                                    .text_color(gpui::white())
                                                    .child("PULSAR ENGINE"),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(gpui::white().opacity(0.55))
                                                    .child(self.project_name.clone()),
                                            ),
                                    )
                                    .child(task_list_widget(
                                        &self.tasks,
                                        self.anim_tick,
                                        &self.statuses,
                                        running_elapsed,
                                    )),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(gpui::white().opacity(0.45))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(self.message.clone()),
                            ),
                    )
                    .child(progress_bar_widget(self.progress, self.anim_tick)),
            )
    }
}

/// Index of the task that prepares the plugin libraries; the install starts
/// when it finishes.
const PREPARE_PLUGINS_TASK: usize = 0;

/// A manager being filled with prepared plugins.
struct PluginInstall {
    manager: plugin_manager::PluginManager,
    queue: std::collections::VecDeque<<plugin_manager::PrewarmedPlugins as IntoIterator>::Item>,
}

impl LoadingScreen {
    /// The plugin libraries are prepared: start installing them here. Running a
    /// plugin's own code needs the UI thread, so it happens one plugin per
    /// frame while the splash animates. When all are in, the manager is staged
    /// for the editor and the plugins are released to preload (they preload on
    /// the task thread, which waits for this).
    fn begin_plugin_install(&mut self) {
        // A second project in this process: the plugins are installed already.
        if let Some(global) = plugin_manager::global() {
            plugin_manager::publish_preload_targets(&global.read());
            return;
        }
        let queue = plugin_manager::take_prewarmed_plugins()
            .unwrap_or_default()
            .into();
        self.plugin_install = Some(PluginInstall {
            manager: plugin_manager::PluginManager::new(),
            queue,
        });
    }

    fn step_plugin_install(&mut self, cx: &mut Context<Self>) {
        let Some(install) = self.plugin_install.as_mut() else {
            return;
        };
        match install.queue.pop_front() {
            Some((_, Ok(prepared))) => {
                match install.manager.install_prepared_plugin(prepared, cx) {
                    Ok(id) => tracing::info!("✅ Successfully loaded plugin: {id}"),
                    Err(e) => tracing::error!("❌ Failed to install plugin: {e}"),
                }
            }
            Some((path, Err(e))) => tracing::error!("❌ Failed to load plugin {path:?}: {e}"),
            None => {
                if let Some(install) = self.plugin_install.take() {
                    plugin_manager::publish_preload_targets(&install.manager);
                    plugin_manager::stage_manager(install.manager);
                }
            }
        }
        cx.notify();
    }
}
