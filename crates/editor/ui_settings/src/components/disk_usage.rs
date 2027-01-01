//! The Disk Usage page: every folder the engine declares
//! (`engine_fs::disk_budget`), with its size and its limit. The project window
//! shows the project's `.pulsar/`, the editor window the per-user app data.
//! Only what the engine can rebuild can be cleared or given another limit.

use std::path::PathBuf;

use editor_task_queue::{TaskDescription, TaskDuration};
use engine_fs::disk_budget::{self, Limit, Root, Usage};
use gpui::{
    div, AnyElement, Context, Corner, IntoElement, ParentElement as _, Styled as _, Window,
};
use rust_i18n::t;
use ui::{
    button::Button, confirm::Confirmation, h_flex, menu::PopupMenuItem, v_flex, ActiveTheme as _,
    Disableable as _, Sizable as _,
};
use ui_common::in_task::InTask as _;

use super::SettingsScreen;
use crate::utils::model::WindowKind;

/// The size limits offered, in MiB.
const LIMITS_MIB: [u64; 10] = [64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768];

#[derive(Default)]
pub(super) struct DiskUsage {
    entries: Vec<Usage>,
    busy: bool,
    started: bool,
    status: Option<String>,
}

#[derive(Clone, Copy)]
enum Change {
    Clear(&'static str),
    Limit(&'static str, Option<u64>),
}

impl SettingsScreen {
    /// The folder the window's page is about.
    fn disk_root(&self) -> Option<(Root, PathBuf)> {
        match self.kind {
            WindowKind::Project => self
                .project_path
                .as_ref()
                .map(|project| (Root::Project, project.join(".pulsar"))),
            WindowKind::Editor => Some((Root::User, pulsar_install_layout::appdata_dir())),
        }
    }

    /// Make `change`, if any, then measure every location again, in a task.
    fn update_disk_usage(&mut self, change: Option<Change>, cx: &mut Context<Self>) {
        let Some((root, base)) = self.disk_root() else {
            return;
        };
        self.disk_usage.busy = true;
        self.disk_usage.started = true;
        self.disk_usage.status = None;
        cx.try_in_task(
            TaskDescription::new("Measure disk usage", "Settings", TaskDuration::Short),
            move |task| {
                let status = change.and_then(|change| match change {
                    Change::Clear(path) => {
                        task.set_phase("Removing generated files");
                        Some(match disk_budget::clear(root, &base, path) {
                            Ok(cleared) if cleared.kept_bytes > 0 => format!(
                                "Cleared {}. {} stayed because it is in use or was written \
                                 recently.",
                                display_size(cleared.removed_bytes),
                                display_size(cleared.kept_bytes)
                            ),
                            Ok(cleared) => {
                                format!("Cleared {}.", display_size(cleared.removed_bytes))
                            }
                            Err(error) => format!("Could not clear {path}. {error}"),
                        })
                    }
                    Change::Limit(path, bytes) => {
                        let appdata = pulsar_install_layout::appdata_dir();
                        disk_budget::set_limit(&appdata, root, path, bytes)
                            .err()
                            .map(|error| format!("Could not save the limit. {error}"))
                    }
                });
                task.set_phase("Measuring folders");
                (status, disk_budget::usage(root, &base))
            },
            |this, result, cx| {
                let (status, mut entries) = match result {
                    Ok(measured) => measured,
                    Err(failed) => {
                        this.disk_usage.busy = false;
                        this.disk_usage.status = Some(failed.to_string());
                        return cx.notify();
                    }
                };
                entries.sort_by_key(|entry| std::cmp::Reverse(entry.bytes));
                this.disk_usage.busy = false;
                this.disk_usage.status = status;
                this.disk_usage.entries = entries;
                cx.notify();
            },
        )
        .detach();
        cx.notify();
    }

    fn ask_clear(&mut self, path: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let what = Confirmation::new(t!("Settings.DiskUsage.Title").to_string())
            .message(t!("Settings.DiskUsage.Clear", folder = path).to_string())
            .ok_text(t!("Settings.DiskUsage.Delete").to_string())
            .danger();
        self.confirm.ask(what, window, cx, move |this, _, cx| {
            this.update_disk_usage(Some(Change::Clear(path)), cx)
        });
    }

    pub(super) fn render_disk_usage(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some((root, _)) = self.disk_root() else {
            return div()
                .child("Open a project to view its disk usage.")
                .into_any_element();
        };
        if !self.disk_usage.started {
            self.update_disk_usage(None, cx);
        }
        let busy = self.disk_usage.busy;
        let mut content = v_flex().w_full().gap_2().pt_3().child(
            h_flex()
                .gap_3()
                .child(
                    Button::new("refresh-disk-usage")
                        .small()
                        .label("Refresh")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.update_disk_usage(None, cx))),
                )
                .child(if busy {
                    "Measuring\u{2026}".into()
                } else {
                    format!(
                        "{} total",
                        display_size(disk_budget::total_bytes(&self.disk_usage.entries))
                    )
                }),
        );
        if let Some(status) = &self.disk_usage.status {
            content = content.child(div().text_sm().child(status.clone()));
        }
        // What is on disk, and what can be given a limit before it is.
        let shown: Vec<Usage> = self
            .disk_usage
            .entries
            .iter()
            .filter(|entry| entry.exists || entry.default_max_bytes.is_some())
            .cloned()
            .collect();
        for (index, entry) in shown.into_iter().enumerate() {
            content = content.child(self.location_row(index, root, entry, busy, cx));
        }
        content.pb_5().into_any_element()
    }

    fn location_row(
        &self,
        index: usize,
        root: Root,
        entry: Usage,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = match root {
            Root::Project => format!(".pulsar/{}", entry.path),
            Root::User => entry.path.to_string(),
        };
        let muted = cx.theme().muted_foreground;
        let path = entry.path;
        let dir = entry.dir.clone();
        let mut actions = h_flex().gap_2().flex_shrink_0();
        if let (Some(default), Limit::Trimmed { max_bytes, .. }) =
            (entry.default_max_bytes, entry.limit)
        {
            let view = cx.entity();
            actions = actions.child(
                Button::new(("disk-limit", index))
                    .small()
                    .outline()
                    .label(format!("Limit {}", display_size(max_bytes)))
                    .dropdown_caret(true)
                    .disabled(busy)
                    .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
                        let choices =
                            std::iter::once((format!("Default ({})", display_size(default)), None))
                                .chain(LIMITS_MIB.into_iter().map(|mib| {
                                    let bytes = mib * 1024 * 1024;
                                    (display_size(bytes), Some(bytes))
                                }));
                        choices.fold(menu, |menu, (label, bytes)| {
                            let view = view.clone();
                            menu.item(
                                PopupMenuItem::new(label)
                                    .checked(bytes.unwrap_or(default) == max_bytes)
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            let change = Change::Limit(path, bytes);
                                            this.update_disk_usage(Some(change), cx);
                                        });
                                    }),
                            )
                        })
                    }),
            );
        }
        if entry.exists {
            actions = actions.child(
                Button::new(("reveal-disk-usage", index))
                    .small()
                    .label("Show folder")
                    .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&dir))),
            );
        }
        if entry.rebuildable.is_some() {
            actions = actions.child(
                Button::new(("clear-disk-usage", index))
                    .small()
                    .label("Clear")
                    .disabled(busy || entry.bytes == 0)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.ask_clear(path, window, cx);
                    })),
            );
        }
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_3()
            .p_3()
            .border_1()
            .border_color(cx.theme().border)
            .child(
                v_flex()
                    .flex_1()
                    // The buttons wrap below before the text gets narrower.
                    .min_w_80()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(format!("{name} · {}", display_size(entry.bytes))),
                    )
                    .children(
                        entry
                            .rebuildable
                            .map(|about| div().text_sm().text_color(muted).child(about)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(limit_note(entry.limit)),
                    ),
            )
            .child(actions)
            .into_any_element()
    }
}

/// What keeps a location from growing, in words.
fn limit_note(limit: Limit) -> String {
    match limit {
        Limit::Trimmed {
            max_bytes,
            max_entries,
        } => format!(
            "Oldest entries are removed above {} or {max_entries} entries, at the next start or \
             project open.",
            display_size(max_bytes)
        ),
        Limit::WarnAbove(bytes) => format!(
            "Never cleared here. The log warns above {}.",
            display_size(bytes)
        ),
        Limit::KeptByOwner => "Limited by the part of the engine that writes it.".into(),
        Limit::DoesNotGrow => "Does not grow with use.".into(),
    }
}

pub(super) fn display_size(bytes: u64) -> String {
    for (unit, size) in [("GB", 1u64 << 30), ("MB", 1 << 20), ("KB", 1 << 10)] {
        if bytes >= size {
            return format!("{:.1} {unit}", bytes as f64 / size as f64);
        }
    }
    format!("{bytes} B")
}
