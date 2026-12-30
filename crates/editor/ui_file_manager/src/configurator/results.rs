//! How an import goes: what the import window shows once it started.

use std::sync::Arc;
use std::time::Duration;

use asset_import::{ImportError, ImportOutcome, Written, STAGE_WAITING};
use editor_task_queue::{TaskId, TaskStatus};
use ui::{Icon, IconName, Sizable as _};

use super::*;

const ROW_HEIGHT: f32 = 60.0;

/// How often the progress of the running imports is read.
const REFRESH: Duration = Duration::from_millis(150);

pub(super) struct Results {
    rows: Vec<ResultRow>,
    _progress: Task<()>,
}

struct ResultRow {
    /// The file and how it is imported, to try again.
    request: ImportRequest,
    source: PathBuf,
    name: String,
    task: TaskId,
    state: State,
    /// It was asked to stop; it may be too late.
    cancelling: bool,
}

/// In the order the window lists them.
#[derive(Debug, PartialEq)]
pub(super) enum State {
    Failed(String),
    /// Its progress, from 0 to 1.
    Running(f32),
    Waiting,
    Cancelled,
    Imported(Written),
}

impl State {
    pub(super) fn rank(&self) -> u8 {
        match self {
            Self::Failed(_) => 0,
            Self::Running(_) => 2,
            Self::Waiting => 3,
            Self::Cancelled => 4,
            Self::Imported(written) if !written.missing.is_empty() => 1,
            Self::Imported(_) => 5,
        }
    }

    fn is_final(&self) -> bool {
        !matches!(self, Self::Running(_) | Self::Waiting)
    }
}

impl From<Result<Written, ImportError>> for State {
    fn from(result: Result<Written, ImportError>) -> Self {
        match result {
            Ok(written) => Self::Imported(written),
            Err(ImportError::Cancelled) => Self::Cancelled,
            Err(ImportError::Failed(error)) => Self::Failed(error),
        }
    }
}

impl ImportConfigurator {
    /// Import `requests`, and show how that goes in this window.
    pub(super) fn run(&mut self, requests: Vec<ImportRequest>, cx: &mut Context<Self>) {
        let (tx, rx) = smol::channel::unbounded::<ImportOutcome>();
        let mut rows = self.results.take().map(|r| r.rows).unwrap_or_default();
        for request in requests {
            let tx = tx.clone();
            let tasks = asset_import::submit(
                request.clone(),
                Arc::new(move |outcome| {
                    let _ = tx.try_send(outcome);
                }),
            );
            for (source, task) in request.sources.iter().zip(tasks) {
                rows.retain(|row| row.source != *source);
                rows.push(ResultRow {
                    request: ImportRequest {
                        sources: vec![source.clone()],
                        ..request.clone()
                    },
                    source: source.clone(),
                    name: name_and_folder(&self.project_root, source).0,
                    task,
                    state: State::Waiting,
                    cancelling: false,
                });
            }
        }
        drop(tx);
        self.results = Some(Results {
            rows,
            _progress: cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(REFRESH).await;
                if !matches!(this.update(cx, |this, cx| this.read_progress(cx)), Ok(true)) {
                    break;
                }
            }),
        });
        cx.notify();

        // Not the window's: it goes on when the window is closed, and then
        // says in the editor window how the import ended.
        let host = self.host;
        cx.spawn(async move |this, cx| {
            let mut ended = Ended::default();
            while let Ok(outcome) = rx.recv().await {
                ended.count(&outcome);
                let _ = this.update(cx, |this, cx| this.finished(outcome, cx));
            }
            if this.upgrade().is_none() {
                cx.update(|cx| tell_host(host, ended, cx));
            }
        })
        .detach();
    }

    pub(super) fn finished(&mut self, outcome: ImportOutcome, cx: &mut Context<Self>) {
        let rows = self
            .results
            .iter_mut()
            .flat_map(|results| &mut results.rows);
        for row in rows {
            if row.source == outcome.source && !row.state.is_final() {
                row.state = outcome.result.clone().into();
            }
        }
        cx.notify();
    }

    /// Read how far the unfinished imports are. Returns whether any is left.
    fn read_progress(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(results) = &mut self.results else {
            return false;
        };
        let mut open: HashMap<TaskId, &mut State> = results
            .rows
            .iter_mut()
            .filter(|row| !row.state.is_final())
            .map(|row| (row.task, &mut row.state))
            .collect();
        if open.is_empty() {
            return false;
        }
        for task in editor_task_queue::global().snapshots() {
            let Some(state) = open.get_mut(&task.id) else {
                continue;
            };
            let waiting = task.status == TaskStatus::Queued
                || task.detail.is_none()
                || task.detail.as_deref() == Some(STAGE_WAITING);
            let now = if waiting {
                State::Waiting
            } else {
                State::Running(task.progress.unwrap_or(0.0))
            };
            if **state != now {
                **state = now;
                cx.notify();
            }
        }
        true
    }

    pub(super) fn render_results(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.results.as_ref().map_or(&[][..], |r| &r.rows);
        let mut order: Vec<usize> = (0..rows.len()).collect();
        order.sort_by_key(|&index| rows[index].state.rank());
        let unfinished = rows.iter().any(|row| !row.state.is_final());
        let hint =
            unfinished.then(|| help_text(t!("FileManager.Import.KeepsGoing").to_string(), cx));
        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex_none()
                    .p_4()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(heading(rows)),
            )
            .child(
                uniform_list(
                    "import-results",
                    order.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .filter_map(|at| this.render_result(*order.get(at)?, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .min_h_0()
                .px_4(),
            )
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(div().flex_1().children(hint))
                    .child(
                        Button::new("import-close")
                            .label(t!("FileManager.Import.Close").to_string())
                            .primary()
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            )
    }

    fn render_result(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let row = self.results.as_ref()?.rows.get(index)?;
        let theme = cx.theme();
        let (icon, color, text) = match &row.state {
            State::Failed(error) => (IconName::CircleX, theme.danger, error.clone()),
            State::Running(_) => (
                IconName::Clock,
                theme.primary,
                t!("FileManager.Import.Converting").to_string(),
            ),
            State::Waiting => (
                IconName::Clock,
                theme.foreground.opacity(HELP_OPACITY),
                t!("FileManager.Import.Waiting").to_string(),
            ),
            State::Cancelled => (
                IconName::CircleX,
                theme.foreground.opacity(HELP_OPACITY),
                t!("FileManager.Import.Cancelled").to_string(),
            ),
            State::Imported(written) if !written.missing.is_empty() => (
                IconName::TriangleAlert,
                theme.warning,
                t!(
                    "FileManager.Import.ImportedWithout",
                    list = written.missing.join("; ")
                )
                .to_string(),
            ),
            State::Imported(written) => (
                IconName::CircleCheck,
                theme.success,
                written_text(&written.files),
            ),
        };
        let bar = match row.state {
            State::Running(progress) => Some(
                div()
                    .w_full()
                    .h(px(3.))
                    .rounded(px(2.))
                    .bg(theme.border)
                    .child(
                        div()
                            .h_full()
                            .rounded(px(2.))
                            .bg(theme.primary)
                            .w(relative(progress)),
                    ),
            ),
            _ => None,
        };
        let element = h_flex()
            .w_full()
            .h(px(ROW_HEIGHT))
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            .child(Icon::new(icon).small().text_color(color))
            .child(
                v_flex()
                    .id(("import-result", index))
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().text_sm().truncate().child(row.name.clone()))
                    .child(help_text(text.clone(), cx).truncate())
                    .children(bar)
                    // A long error is cut off in the row.
                    .tooltip(move |window, cx| {
                        ui::tooltip::Tooltip::new(text.clone()).build(window, cx)
                    }),
            )
            .children(self.result_buttons(index, row, cx));
        Some(element.into_any_element())
    }

    fn result_buttons(&self, index: usize, row: &ResultRow, cx: &mut Context<Self>) -> Vec<Button> {
        match &row.state {
            State::Failed(_) => {
                let task = row.task;
                let log = Button::new(("import-log", index))
                    .label(t!("FileManager.Import.OpenLog").to_string())
                    .ghost()
                    .small()
                    .on_click(move |_, _, cx| {
                        editor_task_queue::request_reveal(task);
                        window_manager::WindowRegistry::update_global(cx, |registry, cx| {
                            registry.open("EditorTasksWindow", cx)
                        });
                    });
                vec![log, self.retry_button(index, row, cx)]
            }
            State::Cancelled => vec![self.retry_button(index, row, cx)],
            State::Waiting | State::Running(_) => {
                let running = matches!(row.state, State::Running(_));
                let help = if running {
                    t!("FileManager.Import.TooLateToCancel")
                } else {
                    t!("FileManager.Import.CancelHelp")
                };
                vec![Button::new(("import-cancel", index))
                    .label(t!("FileManager.Import.Cancel").to_string())
                    .tooltip(help.to_string())
                    .outline()
                    .small()
                    .disabled(running || row.cancelling)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let results = this.results.as_mut();
                        if let Some(row) = results.and_then(|r| r.rows.get_mut(index)) {
                            row.cancelling = editor_task_queue::global().cancel(row.task);
                        }
                        cx.notify();
                    }))]
            }
            State::Imported(written) => {
                let Some(asset) = written.files.first() else {
                    return Vec::new();
                };
                let request = plugin_editor_api::RevealAsset {
                    // With the platform's separators, as the file view has it.
                    path: self.project_root.join(asset).components().collect(),
                    project_root: Some(self.project_root.clone()),
                };
                vec![Button::new(("import-show", index))
                    .label(t!("FileManager.Import.Show").to_string())
                    .outline()
                    .small()
                    .on_click(move |_, window, cx| {
                        window.dispatch_action(Box::new(request.clone()), cx)
                    })]
            }
        }
    }

    fn retry_button(&self, index: usize, row: &ResultRow, cx: &mut Context<Self>) -> Button {
        let request = row.request.clone();
        Button::new(("import-retry", index))
            .label(t!("FileManager.Import.TryAgain").to_string())
            .outline()
            .small()
            .on_click(cx.listener(move |this, _, _, cx| this.run(vec![request.clone()], cx)))
    }

    #[cfg(test)]
    pub(super) fn result_states(&self) -> Vec<(&str, &State)> {
        let rows = self.results.iter().flat_map(|results| &results.rows);
        rows.map(|row| (row.name.as_str(), &row.state)).collect()
    }
}

/// How many imports are where: `4 imported, 1 in progress, 1 failed`.
fn heading(rows: &[ResultRow]) -> String {
    let count = |ranks: &[u8]| {
        rows.iter()
            .filter(|row| ranks.contains(&row.state.rank()))
            .count()
    };
    [
        (count(&[1, 5]), "FileManager.Import.CountImported"),
        (count(&[2, 3]), "FileManager.Import.CountRunning"),
        (count(&[0]), "FileManager.Import.CountFailed"),
        (count(&[1]), "FileManager.Import.CountIncomplete"),
        (count(&[4]), "FileManager.Import.CountCancelled"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, key)| t!(key, count = count).to_string())
    .collect::<Vec<_>>()
    .join(", ")
}

/// The files an import wrote: the main one, and how many more.
fn written_text(files: &[String]) -> String {
    let Some(asset) = files.first() else {
        return String::new();
    };
    match files.len() - 1 {
        0 => asset.clone(),
        1 => t!("FileManager.Import.AndOneMore", asset = asset).to_string(),
        more => t!("FileManager.Import.AndMore", asset = asset, count = more).to_string(),
    }
}

/// How many files of an import ended how.
#[derive(Clone, Copy, Default)]
pub(crate) struct Ended {
    pub imported: usize,
    /// Of `imported`, those that did without something.
    pub incomplete: usize,
    pub failed: usize,
}

impl Ended {
    pub fn count(&mut self, outcome: &ImportOutcome) {
        match &outcome.result {
            Ok(written) => {
                self.imported += 1;
                self.incomplete += usize::from(!written.missing.is_empty());
            }
            Err(ImportError::Failed(_)) => self.failed += 1,
            Err(ImportError::Cancelled) => {}
        }
    }
}

/// Say in the editor window how an import ended whose window was closed.
pub(crate) fn tell_host(host: AnyWindowHandle, ended: Ended, cx: &mut App) {
    let Ended {
        imported,
        incomplete,
        failed,
    } = ended;
    let notification = if failed > 0 {
        let text = t!("FileManager.Import.EndedWithFailures", count = failed).to_string();
        Notification::error(text).autohide(false)
    } else if incomplete > 0 {
        let text = t!("FileManager.Import.EndedIncomplete", count = incomplete).to_string();
        Notification::warning(text).autohide(false)
    } else if imported > 0 {
        Notification::success(t!("FileManager.Import.CountImported", count = imported).to_string())
    } else {
        return;
    };
    // That window may be closed too; the Tasks window still lists the import.
    let _ = host.update(cx, |_, window, cx| {
        window.push_notification(notification, cx)
    });
}
