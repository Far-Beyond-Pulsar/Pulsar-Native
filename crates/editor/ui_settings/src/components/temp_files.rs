use editor_task_queue::{TaskDescription, TaskDuration};
use engine_fs::project_temp::{self, Area, Entry};
use gpui::{div, px, AnyElement, Context, IntoElement, ParentElement as _, Styled as _};
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Sizable as _,
};
use ui_common::in_task::InTask as _;

use super::SettingsScreen;

#[derive(Clone)]
struct Cleanup {
    area: Option<Area>,
    chat: Option<String>,
    old_only: bool,
}

#[derive(Default)]
pub(super) struct TempFiles {
    entries: Vec<Entry>,
    busy: bool,
    started: bool,
    confirm: Option<Cleanup>,
    status: Option<String>,
}

impl SettingsScreen {
    fn update_temp_files(&mut self, cleanup: Option<Cleanup>, cx: &mut Context<Self>) {
        let Some(project) = self.project_path.clone() else {
            return;
        };
        self.temp_files.busy = true;
        self.temp_files.started = true;
        self.temp_files.status = None;
        cx.in_task(
            TaskDescription::new(
                "Manage project temp files",
                "Project settings",
                TaskDuration::Short,
            ),
            move |task| {
                let result = cleanup
                    .map(|cleanup| {
                        task.set_phase("Removing temporary files");
                        let mut errors = Vec::new();
                        for area in Area::ALL
                            .into_iter()
                            .filter(|area| cleanup.area.is_none_or(|selected| selected == *area))
                        {
                            if let Err(error) = project_temp::clear(
                                &project,
                                area,
                                cleanup.chat.as_deref(),
                                cleanup.old_only,
                            ) {
                                errors.push(format!("{}: {error}", area.title()));
                            }
                        }
                        if errors.is_empty() {
                            Ok(())
                        } else {
                            Err(errors.join("\n"))
                        }
                    })
                    .transpose();
                task.set_phase("Measuring project storage");
                (result, project_temp::inventory(&project))
            },
            |this, (cleanup, inventory), cx| {
                this.temp_files.busy = false;
                if let Err(error) = cleanup {
                    this.temp_files.status =
                        Some(format!("Some files could not be cleared. {error}"));
                } else if cleanup.ok().flatten().is_some() {
                    this.temp_files.status = Some("Cleanup complete.".into());
                }
                match inventory {
                    Ok(entries) => this.temp_files.entries = entries,
                    Err(error) => {
                        this.temp_files.status = Some(format!("Could not read temp files. {error}"))
                    }
                }
                cx.notify();
            },
        )
        .detach();
        cx.notify();
    }

    pub(super) fn render_temp_files(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.project_path.is_none() {
            return div()
                .child("Open a project to view its temp files.")
                .into_any_element();
        }
        if !self.temp_files.started {
            self.update_temp_files(None, cx);
        }
        let busy = self.temp_files.busy;
        let total = self
            .temp_files
            .entries
            .iter()
            .fold(0u64, |sum, entry| sum.saturating_add(entry.bytes));
        let has_files = self.temp_files.entries.iter().any(|entry| entry.files > 0);
        let mut content = v_flex().gap_3().pt_3().child(
            h_flex()
                .gap_3()
                .child(
                    Button::new("refresh-temp-files")
                        .small()
                        .label("Refresh")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.update_temp_files(None, cx))),
                )
                .child(
                    Button::new("clear-project-old-temp-files")
                        .small()
                        .label("Clear all files older than 30 days")
                        .disabled(busy || !has_files || self.temp_files.confirm.is_some())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.temp_files.confirm = Some(Cleanup {
                                area: None,
                                chat: None,
                                old_only: true,
                            });
                            cx.notify();
                        })),
                )
                .child(if busy {
                    "Checking project storage…".into()
                } else {
                    format!("{} total", display_size(total))
                }),
        );
        if let Some(status) = &self.temp_files.status {
            content = content.child(div().text_sm().child(status.clone()));
        }
        if let Some(cleanup) = &self.temp_files.confirm {
            let cleanup = cleanup.clone();
            let selection = cleanup
                .chat
                .as_deref()
                .or_else(|| cleanup.area.map(Area::title))
                .unwrap_or("all project temp folders");
            let prompt = if cleanup.old_only {
                format!("Permanently delete files older than 30 days from {selection}?")
            } else {
                format!("Permanently clear {selection}?")
            };
            content = content.child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(prompt)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("confirm-temp-cleanup")
                                    .small()
                                    .primary()
                                    .label("Delete files")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.temp_files.confirm = None;
                                        this.update_temp_files(Some(cleanup.clone()), cx);
                                    })),
                            )
                            .child(
                                Button::new("cancel-temp-cleanup")
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.temp_files.confirm = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }

        for (index, area) in Area::ALL.into_iter().enumerate() {
            let entries = self
                .temp_files
                .entries
                .iter()
                .filter(|entry| entry.area == area);
            let (bytes, old, files) = entries.clone().fold((0u64, 0u64, 0usize), |total, entry| {
                (
                    total.0.saturating_add(entry.bytes),
                    total.1.saturating_add(entry.old_bytes),
                    total.2 + entry.files,
                )
            });
            let details = match area {
                Area::Cache => {
                    "Generated project caches and previews. The live asset index is retained."
                }
                Area::Memories => "Notes the agent can reuse across chats in this project.",
                Area::Scratch => "Working files and drafts for individual chats.",
            };
            let disabled = busy || self.temp_files.confirm.is_some();
            let mut group = v_flex()
                .w_full()
                .gap_2()
                .p_3()
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(area.title()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(details),
                )
                .child(storage_row(
                    index, area, None, bytes, old, files, disabled, cx,
                ));
            for (row, entry) in entries.enumerate() {
                if entry.files == 0 {
                    continue;
                }
                let path = entry.path.clone();
                let row_id = index + (row + 1) * Area::ALL.len();
                group = group.child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(
                            Button::new(("reveal-temp-files", row_id))
                                .xsmall()
                                .label("Show folder")
                                .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&path))),
                        )
                        .child(if area == Area::Scratch {
                            storage_row(
                                row_id,
                                area,
                                Some(entry.name.clone()),
                                entry.bytes,
                                entry.old_bytes,
                                entry.files,
                                disabled,
                                cx,
                            )
                        } else {
                            div()
                                .text_sm()
                                .child(format!("{} · {}", entry.name, display_size(entry.bytes)))
                                .into_any_element()
                        }),
                );
            }
            content = content.child(group);
        }
        content.pb(px(20.)).into_any_element()
    }
}

fn storage_row(
    id: usize,
    area: Area,
    chat: Option<String>,
    bytes: u64,
    old: u64,
    files: usize,
    disabled: bool,
    cx: &mut Context<SettingsScreen>,
) -> AnyElement {
    let mut label = format!("{} · {files} files", display_size(bytes));
    if let Some(chat) = &chat {
        label = format!("{chat} · {label}");
    }
    let old_chat = chat.clone();
    h_flex()
        .flex_1()
        .flex_wrap()
        .gap_2()
        .child(div().flex_1().text_sm().child(label))
        .child(
            Button::new(("clear-old-temp-files", id))
                .small()
                .label(format!("Clear older than 30 days ({})", display_size(old)))
                .disabled(disabled || files == 0)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.temp_files.confirm = Some(Cleanup {
                        area: Some(area),
                        chat: old_chat.clone(),
                        old_only: true,
                    });
                    cx.notify();
                })),
        )
        .child(
            Button::new(("clear-all-temp-files", id))
                .small()
                .label("Clear all")
                .disabled(disabled || files == 0)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.temp_files.confirm = Some(Cleanup {
                        area: Some(area),
                        chat: chat.clone(),
                        old_only: false,
                    });
                    cx.notify();
                })),
        )
        .into_any_element()
}

fn display_size(bytes: u64) -> String {
    for (unit, size) in [("GB", 1 << 30), ("MB", 1 << 20), ("KB", 1 << 10)] {
        if bytes >= size {
            return format!("{:.1} {unit}", bytes as f64 / size as f64);
        }
    }
    format!("{bytes} B")
}
