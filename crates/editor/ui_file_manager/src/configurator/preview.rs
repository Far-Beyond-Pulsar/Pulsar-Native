//! What the chosen settings would make of a file, asked for with a button:
//! the source is read and converted, and nothing is written.

use serde_json::Value;

use super::*;

/// One preview: what it was asked about, and the answer once there is one.
pub(super) struct Preview {
    pub file: PathBuf,
    pub options: Value,
    pub lines: Option<Result<Vec<(String, String)>, String>>,
}

impl ImportConfigurator {
    /// The file and settings a preview of the shown format is about, when its
    /// importer has one: the first checked file.
    fn preview_subject(&self) -> Option<(PathBuf, Value)> {
        let format = self.formats.get(self.selected)?;
        if !asset_import::importer_for(&format.ext)?.previews() {
            return None;
        }
        let file = format.checked().next()?.path.clone();
        Some((file, format.options()))
    }

    /// The preview of what is chosen now, not of settings since changed.
    pub(super) fn current_preview(&self) -> Option<&Preview> {
        let (file, options) = self.preview_subject()?;
        self.preview
            .as_ref()
            .filter(|preview| preview.file == file && preview.options == options)
    }

    pub(super) fn request_preview(&mut self, cx: &mut Context<Self>) {
        let Some((file, options)) = self.preview_subject() else {
            return;
        };
        let Some(importer) = self
            .formats
            .get(self.selected)
            .and_then(|format| asset_import::importer_for(&format.ext))
        else {
            return;
        };
        self.preview = Some(Preview {
            file: file.clone(),
            options: options.clone(),
            lines: None,
        });
        cx.notify();
        let (tx, rx) = smol::channel::bounded(1);
        let (source, saved) = (file.clone(), options.clone());
        editor_task_queue::global().submit(
            editor_task_queue::TaskDescription::new(
                "Preview an import",
                "import",
                editor_task_queue::TaskDuration::Short,
            ),
            move |_| {
                let folder = source.parent().unwrap_or(Path::new(""));
                let asset = importer.asset_path(folder, &source);
                let ext = source
                    .extension()
                    .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                let values = importer.stored_options(&asset, &ext, Some(&saved));
                let _ = tx.send_blocking(importer.preview(&source, &values));
                Ok::<(), String>(())
            },
        );
        cx.spawn(async move |this, cx| {
            // A closed channel means the task failed; its log says why.
            let Ok(lines) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(preview) = &mut this.preview {
                    if preview.file == file && preview.options == options {
                        preview.lines = Some(lines);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn render_preview(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some((file, _)) = self.preview_subject() else {
            return Vec::new();
        };
        let (name, _) = name_and_folder(&self.project_root, &file);
        let title = t!("FileManager.Import.Preview", file = name).to_string();
        let mut rows = vec![group_heading(title, cx).pt_4().into_any_element()];
        match self.current_preview().map(|preview| &preview.lines) {
            None => rows.push(
                h_flex()
                    .child(
                        Button::new("import-preview")
                            .label(t!("FileManager.Import.ShowPreview").to_string())
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.request_preview(cx))),
                    )
                    .into_any_element(),
            ),
            Some(None) => {
                let text = t!("FileManager.Import.Previewing").to_string();
                rows.push(help_text(text, cx).into_any_element());
            }
            Some(Some(Err(problem))) => {
                rows.push(help_text(problem.clone(), cx).into_any_element());
            }
            Some(Some(Ok(lines))) => rows.extend(lines.iter().map(|(label, value)| {
                h_flex()
                    .w_full()
                    .gap_4()
                    .text_sm()
                    .child(div().flex_1().min_w_0().child(label.clone()))
                    .child(div().flex_none().child(value.clone()))
                    .into_any_element()
            })),
        }
        rows
    }
}
