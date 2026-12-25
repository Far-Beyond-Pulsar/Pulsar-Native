//! The files on offer: the list on the left of the import window.

use std::collections::HashSet;

use ui::checkbox::Checkbox;

use super::*;

/// Every row is as tall, so that a long list only builds what shows.
const ROW_HEIGHT: f32 = 46.0;

/// A source file on offer.
pub(super) struct SourceFile {
    pub path: PathBuf,
    pub name: String,
    pub folder: String,
    pub size: u64,
    /// The asset it becomes.
    pub asset: PathBuf,
    /// A file the import would write over.
    pub replaces: Option<PathBuf>,
    pub checked: bool,
}

impl SourceFile {
    /// Reads the disk.
    pub fn read(project_root: &Path, source: &Path, importer: &dyn asset_import::Importer) -> Self {
        use engine_fs::virtual_fs;
        let (name, folder) = name_and_folder(project_root, source);
        let asset = importer.asset_path(source.parent().unwrap_or(project_root), source);
        Self {
            path: source.to_path_buf(),
            name,
            folder,
            size: virtual_fs::metadata(source).map_or(0, |meta| meta.size),
            replaces: asset_import::replaced_file(importer, &asset),
            asset,
            checked: true,
        }
    }

    fn asset_name(&self) -> String {
        let name = self.asset.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }
}

/// The assets more than one of `files` would write: the last one would win.
pub(super) fn contested_assets<'a>(
    files: impl Iterator<Item = &'a SourceFile>,
) -> HashSet<PathBuf> {
    let mut written = HashSet::new();
    files
        .filter(|file| !written.insert(&file.asset))
        .map(|file| file.asset.clone())
        .collect()
}

/// `bytes` for people: `840 KB`, `1.2 MB`.
fn size_text(bytes: u64) -> String {
    let kilobytes = bytes as f64 / 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if kilobytes < 1000.0 {
        format!("{kilobytes:.0} KB")
    } else {
        format!("{:.1} MB", kilobytes / 1024.0)
    }
}

impl ImportConfigurator {
    pub(super) fn render_files(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .w(px(320.))
            .h_full()
            .border_r_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().sidebar)
            .child(
                uniform_list(
                    "import-files",
                    self.rows.len(),
                    cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                        range
                            .filter_map(|index| match *this.rows.get(index)? {
                                Row::Format(format) => this.render_format_row(format, cx),
                                Row::File(format, file) => this.render_file_row(format, file, cx),
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .size_full(),
            )
    }

    /// A row that shows the settings of `format` when it is clicked.
    fn row(
        &self,
        id: impl Into<ElementId>,
        format: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        h_flex()
            .id(id)
            .w_full()
            .h(px(ROW_HEIGHT))
            .items_center()
            .gap_3()
            .pr_3()
            .cursor_pointer()
            .hover(|row| row.bg(cx.theme().list_hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = format;
                cx.notify();
            }))
    }

    fn render_format_row(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let format = self.formats.get(index)?;
        let (checked, total) = (format.checked().count(), format.files.len());
        let shown = index == self.selected;
        let marker = if shown {
            cx.theme().primary
        } else {
            cx.theme().transparent
        };
        let row = self
            .row(("import-format", index), index, cx)
            .pl_3()
            .border_l_2()
            .border_color(marker)
            .when(shown, |row| row.bg(cx.theme().list_active))
            .child(
                Checkbox::new(("import-all", index))
                    .checked(checked == total)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(format) = this.formats.get_mut(index) {
                            for file in &mut format.files {
                                file.checked = *checked;
                            }
                        }
                        this.files_changed(cx);
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format.name()),
            )
            .child(help_text(
                t!(
                    "FileManager.Import.CheckedOf",
                    checked = checked,
                    total = total
                )
                .to_string(),
                cx,
            ));
        Some(row.into_any_element())
    }

    fn render_file_row(
        &self,
        format_index: usize,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let file = self.formats.get(format_index)?.files.get(index)?;
        let size = size_text(file.size);
        let details = if file.checked && self.contested.contains(&file.asset) {
            let text = t!("FileManager.Import.SameAsset", asset = file.asset_name());
            help_text(text.to_string(), cx).text_color(cx.theme().warning)
        } else if let Some(replaced) = &file.replaces {
            let name = replaced.file_name().unwrap_or_default().to_string_lossy();
            let text = t!("FileManager.Import.Replaces", asset = name);
            help_text(format!("{size} · {text}"), cx)
        } else if file.folder.is_empty() {
            help_text(size, cx)
        } else {
            help_text(format!("{} · {size}", file.folder), cx)
        };
        let id = ElementId::Name(format!("import-file-{}", file.path.display()).into());
        let toggle = ElementId::Name(format!("import-check-{}", file.path.display()).into());
        let row = self
            .row(id, format_index, cx)
            .pl_8()
            .child(
                Checkbox::new(toggle)
                    .checked(file.checked)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        let format = this.formats.get_mut(format_index);
                        if let Some(file) = format.and_then(|format| format.files.get_mut(index)) {
                            file.checked = *checked;
                        }
                        this.files_changed(cx);
                    })),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().truncate().child(file.name.clone()))
                    .child(details.truncate()),
            );
        Some(row.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::size_text;

    #[test]
    fn sizes_read_as_people_write_them() {
        let sizes = [12, 860_160, 1_258_291].map(size_text);
        assert_eq!(sizes, ["12 B", "840 KB", "1.2 MB"]);
    }
}
