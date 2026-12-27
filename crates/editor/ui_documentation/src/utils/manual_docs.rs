use crate::DocumentationWindow;
use crate::utils::doc_source::DocSource;
use gpui::{prelude::*, *};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use ui::ContextModal as _;
use ui::input::{InputState, TabSize};
use ui::notification::Notification;
use ui_common::document_io;

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_directory: bool,
    pub depth: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ViewMode {
    Editor,
    Preview,
    Split,
}

pub struct ManualDocsState {
    pub project_root: Option<PathBuf>,
    pub docs_folder: Option<PathBuf>,
    pub file_tree: Vec<FileEntry>,
    pub visible_entries: Vec<usize>,
    pub expanded_folders: HashSet<PathBuf>,
    pub selected_file: Option<PathBuf>,
    pub current_markdown: String,
    /// The text last read from or written to disk; the editor differs from it when unsaved.
    pub saved_markdown: String,
    pub markdown_preview: String,
    pub editor_input_state: Entity<InputState>,
    pub view_mode: ViewMode,
    /// The selected file's part in a shared editing session.
    pub shared: Option<super::shared_doc::SharedGuide>,
    /// The guide being read. Until it is there the editor is not shown, so
    /// nothing can be typed that reading it would replace, or saved over it.
    pub opening: Option<Task<()>>,
    /// The running walk of the guides folder; a newer one replaces it.
    tree_load: Option<Task<()>>,
    /// The running read of a file the shared session wrote.
    pub(crate) disk_read: Option<Task<()>>,
    /// The `file://` address of each image link of the open guide, or none
    /// when there is no such file.
    images: HashMap<String, Option<String>>,
    image_load: Option<Task<()>>,
}

impl DocSource for ManualDocsState {
    fn placeholder() -> &'static str {
        ""
    }

    fn initial_content() -> String {
        String::new()
    }
}

impl ManualDocsState {
    pub fn file_entries(&self) -> Vec<FileEntry> {
        self.visible_entries
            .iter()
            .map(|&idx| self.file_tree[idx].clone())
            .collect()
    }

    pub fn new(window: &mut Window, cx: &mut App, project_root: Option<PathBuf>) -> Self {
        let editor_input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .code_editor("markdown")
                .line_number(true)
                .minimap(true)
                .tab_size(TabSize {
                    tab_size: 4,
                    hard_tabs: false,
                })
                .soft_wrap(true)
        });

        Self {
            project_root: project_root.clone(),
            docs_folder: project_root.as_ref().map(|p| p.join("docs")),
            file_tree: Vec::new(),
            visible_entries: Vec::new(),
            expanded_folders: HashSet::new(),
            selected_file: None,
            current_markdown: String::new(),
            saved_markdown: String::new(),
            markdown_preview: String::new(),
            editor_input_state,
            view_mode: ViewMode::Split,
            shared: None,
            opening: None,
            tree_load: None,
            disk_read: None,
            images: HashMap::new(),
            image_load: None,
        }
    }

    /// Walk the guides folder off the UI thread, making it on the first use.
    pub fn load_file_tree(&mut self, cx: &mut Context<DocumentationWindow>) {
        let Some(docs_folder) = self.docs_folder.clone() else {
            self.file_tree.clear();
            self.visible_entries.clear();
            return;
        };
        let expanded = self.expanded_folders.clone();
        self.tree_load = Some(document_io::read(
            cx,
            &docs_folder,
            move |folder| read_tree(folder, &expanded),
            |this, tree, cx| {
                this.manual_docs.file_tree = tree;
                this.manual_docs.rebuild_visible_list();
                cx.notify();
            },
        ));
    }

    pub fn rebuild_visible_list(&mut self) {
        self.visible_entries.clear();

        for (idx, _) in self.file_tree.iter().enumerate() {
            self.visible_entries.push(idx);
        }
    }

    pub fn toggle_folder(&mut self, path: PathBuf, cx: &mut Context<DocumentationWindow>) {
        if self.expanded_folders.contains(&path) {
            self.expanded_folders.remove(&path);
        } else {
            self.expanded_folders.insert(path);
        }

        self.load_file_tree(cx);
    }

    /// Open the guide at `path`, reading it off the UI thread. The guide open
    /// now is closed at once; the caller has asked about its unsaved text.
    pub fn select_file(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<DocumentationWindow>,
    ) {
        // Before the input takes the new text, which is not the old file's.
        self.unshare(cx);
        self.selected_file = None;
        self.current_markdown.clear();
        self.saved_markdown.clear();
        self.markdown_preview.clear();
        self.images.clear();
        self.image_load = None;
        self.disk_read = None;

        self.opening = Some(document_io::read_in(
            window,
            cx,
            &path.clone(),
            |path| {
                engine_fs::virtual_fs::read_to_string(path).map_err(|error| format!("{error:#}"))
            },
            move |this, read, window, cx| {
                this.manual_docs.opening = None;
                match read {
                    Ok(content) => this.manual_docs.show_file(path, content, window, cx),
                    Err(error) => report(
                        format!("Could not open {}: {error}", path.display()),
                        window,
                        cx,
                    ),
                }
                cx.notify();
            },
        ));
    }

    fn show_file(
        &mut self,
        path: PathBuf,
        content: String,
        window: &mut Window,
        cx: &mut Context<DocumentationWindow>,
    ) {
        self.editor_input_state.update(cx, |editor, cx| {
            editor.set_value(content.clone(), window, cx);
        });
        self.selected_file = Some(path);
        self.saved_markdown = content.clone();
        self.current_markdown = content;
        self.update_preview(cx);
        self.share(window, cx);
    }

    pub fn update_preview(&mut self, cx: &mut Context<DocumentationWindow>) {
        let content = self.editor_input_state.read(cx).value().to_string();
        self.markdown_preview = rewrite_image_urls(&content, &self.images);
        self.current_markdown = content;
        self.resolve_images(cx);
    }

    /// Look up, off the UI thread, the image links not looked up yet, then
    /// draw the preview again.
    fn resolve_images(&mut self, cx: &mut Context<DocumentationWindow>) {
        // One runs at a time; its end asks again for what was typed meanwhile.
        if self.image_load.is_some() {
            return;
        }
        let Some(folder) = self.selected_file.as_deref().and_then(Path::parent) else {
            return;
        };
        let unknown: Vec<String> = relative_images(&self.current_markdown)
            .into_iter()
            .filter(|url| !self.images.contains_key(url))
            .collect();
        if unknown.is_empty() {
            return;
        }
        self.image_load = Some(document_io::read(
            cx,
            folder,
            move |folder| {
                unknown
                    .into_iter()
                    .map(|url| {
                        let resolved = resolve_image(folder, &url);
                        (url, resolved)
                    })
                    .collect::<Vec<_>>()
            },
            |this, resolved, cx| {
                this.manual_docs.image_load = None;
                this.manual_docs.images.extend(resolved);
                this.manual_docs.update_preview(cx);
                cx.notify();
            },
        ));
    }

    /// Write the open guide, off the UI thread. It stays unsaved until the
    /// file has it, and when the write fails.
    pub fn save_current_file(
        &mut self,
        window: &mut Window,
        cx: &mut Context<DocumentationWindow>,
    ) {
        let Some(path) = self.selected_file.clone() else {
            return;
        };

        let content = self.editor_input_state.read(cx).value().to_string();
        self.current_markdown = content.clone();
        // A read begun before this save would bring the old text back.
        self.disk_read = None;
        // An image added since it was looked for is found again.
        self.images.clear();

        let written = content.clone();
        let saved = path.clone();
        document_io::write_in(
            window,
            cx,
            path,
            move |path| {
                engine_fs::virtual_fs::write_file(path, written.as_bytes())
                    .map_err(|error| error.to_string())
            },
            move |this, result, window, cx| {
                match result {
                    Ok(()) if this.manual_docs.selected_file.as_ref() == Some(&saved) => {
                        this.manual_docs.saved_markdown = content;
                        this.manual_docs.update_preview(cx);
                    }
                    Ok(()) => {}
                    Err(error) => report(
                        format!("Could not save {}: {error}", saved.display()),
                        window,
                        cx,
                    ),
                }
                cx.notify();
            },
        );
    }

    /// Make the guide `name`, off the UI thread, and open it; `made` runs
    /// then. It is not opened over text typed since this was asked.
    pub fn create_new_file(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<DocumentationWindow>,
        made: impl FnOnce(&mut DocumentationWindow) + 'static,
    ) {
        let Some(docs_folder) = &self.docs_folder else {
            return;
        };

        let file_path = docs_folder.join(markdown_file_name(&name));
        let text = format!("# {}\n\n", name.trim_end_matches(".md"));
        let shown = self.editor_input_state.read(cx).value().to_string();

        let path = file_path.clone();
        document_io::write_in(
            window,
            cx,
            path,
            move |path| {
                if engine_fs::virtual_fs::exists(path).unwrap_or(true) {
                    return Err("File already exists".to_owned());
                }
                engine_fs::virtual_fs::write_file(path, text.as_bytes())
                    .map_err(|error| error.to_string())
            },
            move |this, result, window, cx| {
                match result {
                    Ok(()) => {
                        made(this);
                        this.manual_docs.load_file_tree(cx);
                        if this
                            .manual_docs
                            .editor_input_state
                            .read(cx)
                            .value()
                            .as_ref()
                            == shown
                        {
                            this.manual_docs.select_file(file_path, window, cx);
                        }
                    }
                    Err(error) => report(format!("Failed to create file: {error}"), window, cx),
                }
                cx.notify();
            },
        );
    }

    pub fn set_view_mode(&mut self, mode: ViewMode) {
        self.view_mode = mode;
    }
}

impl ManualDocsState {
    /// The open file has edits that are not on disk.
    pub fn is_dirty(&self) -> bool {
        self.selected_file.is_some() && self.current_markdown != self.saved_markdown
    }

    /// The open file's name when it has unsaved edits.
    pub fn unsaved_file_name(&self) -> Option<String> {
        let path = self.selected_file.as_ref().filter(|_| self.is_dirty())?;
        Some(path.file_name()?.to_string_lossy().into_owned())
    }
}

/// Collect markdown files and directories under `path` (sorted by name, hidden
/// entries skipped); descend only into directories listed in `expanded`.
fn scan_docs_dir(path: &Path, depth: usize, expanded: &HashSet<PathBuf>, out: &mut Vec<FileEntry>) {
    let Ok(mut entries) = engine_fs::virtual_fs::list_dir(path) else {
        return;
    };

    entries.sort_by(|a, b| a.name.cmp(&b.name));

    for entry in entries {
        let path = path.join(&entry.name);
        let name = entry.name;

        if name.starts_with('.') {
            continue;
        }

        let is_directory = entry.is_dir;

        if !is_directory && !name.ends_with(".md") {
            continue;
        }

        out.push(FileEntry {
            name,
            path: path.clone(),
            is_directory,
            depth,
        });

        if is_directory && expanded.contains(&path) {
            scan_docs_dir(&path, depth + 1, expanded, out);
        }
    }
}

/// Name for a new guide: `name` with a `.md` extension appended if missing.
fn markdown_file_name(name: &str) -> String {
    if name.ends_with(".md") {
        name.to_string()
    } else {
        format!("{}.md", name)
    }
}

/// Every guide and folder under `docs_folder`, which is made, with a first
/// page, when it is not there yet. Blocks: not for the UI thread.
fn read_tree(docs_folder: &Path, expanded: &HashSet<PathBuf>) -> Vec<FileEntry> {
    // A check that failed says nothing: the first page must not replace one
    // that is there.
    if !engine_fs::virtual_fs::exists(docs_folder).unwrap_or(true) {
        let _ = engine_fs::virtual_fs::create_dir_all(docs_folder);

        let readme_path = docs_folder.join("README.md");
        let _ = engine_fs::virtual_fs::write_file(
            &readme_path,
            b"# Project Documentation\n\nWelcome to your project documentation!\n\n## Getting Started\n\nAdd your documentation here.",
        );
    }

    let mut tree = Vec::new();
    scan_docs_dir(docs_folder, 0, expanded, &mut tree);
    tree
}

fn report(message: String, window: &mut Window, cx: &mut App) {
    tracing::error!("{message}");
    window.push_notification(Notification::error(message), cx);
}

fn image_link() -> Regex {
    Regex::new(r"!\[([^\]]*)\]\(([^)]+)\)").expect("the regex literal is valid")
}

/// Whether `url` names a file beside the guide, not an address.
fn is_relative(url: &str) -> bool {
    !(url.starts_with("http://") || url.starts_with("https://") || url.starts_with("file://"))
}

/// The image links of `markdown` that name files.
fn relative_images(markdown: &str) -> Vec<String> {
    image_link()
        .captures_iter(markdown)
        .map(|caps| caps[2].to_string())
        .filter(|url| is_relative(url))
        .collect()
}

/// The `file://` address of the image `url` of a guide in `folder`, or none
/// when there is no such file. Blocks: not for the UI thread.
fn resolve_image(folder: &Path, url: &str) -> Option<String> {
    let absolute_path = engine_fs::virtual_fs::canonicalize(&folder.join(url)).ok()?;
    #[cfg(target_os = "windows")]
    let file_url = format!(
        "file:///{}",
        absolute_path.display().to_string().replace("\\", "/")
    );
    #[cfg(not(target_os = "windows"))]
    let file_url = format!("file://{}", absolute_path.display());

    Some(file_url)
}

/// Rewrite the image links of `markdown` that `images` has an address for, so
/// the preview can load them. Others are left as they are.
fn rewrite_image_urls(markdown: &str, images: &HashMap<String, Option<String>>) -> String {
    image_link()
        .replace_all(markdown, |caps: &regex::Captures| {
            match images.get(&caps[2]) {
                Some(Some(file_url)) => format!("![{}]({})", &caps[1], file_url),
                _ => caps[0].to_string(),
            }
        })
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` (pulled in by `super::*`) exports a `test` macro that would shadow `#[test]`.
    use core::prelude::v1::test;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ui_documentation_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn markdown_file_name_appends_extension_once() {
        assert_eq!(markdown_file_name("guide"), "guide.md");
        assert_eq!(markdown_file_name("guide.md"), "guide.md");
    }

    #[test]
    fn scan_lists_sorted_markdown_and_dirs_skipping_hidden_and_other_files() {
        let root = temp_dir("scan");
        fs::write(root.join("b.md"), "").unwrap();
        fs::write(root.join("a.md"), "").unwrap();
        fs::write(root.join("notes.txt"), "").unwrap();
        fs::write(root.join(".hidden.md"), "").unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub").join("inner.md"), "").unwrap();

        let mut out = Vec::new();
        scan_docs_dir(&root, 0, &HashSet::new(), &mut out);
        let names: Vec<_> = out
            .iter()
            .map(|e| (e.name.as_str(), e.is_directory, e.depth))
            .collect();
        assert_eq!(
            names,
            vec![("a.md", false, 0), ("b.md", false, 0), ("sub", true, 0)]
        );

        let expanded: HashSet<PathBuf> = [root.join("sub")].into();
        let mut out = Vec::new();
        scan_docs_dir(&root, 0, &expanded, &mut out);
        let names: Vec<_> = out.iter().map(|e| (e.name.as_str(), e.depth)).collect();
        assert_eq!(
            names,
            vec![("a.md", 0), ("b.md", 0), ("sub", 0), ("inner.md", 1)]
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_of_missing_directory_yields_nothing() {
        let mut out = Vec::new();
        scan_docs_dir(
            Path::new("definitely/not/here"),
            0,
            &HashSet::new(),
            &mut out,
        );
        assert!(out.is_empty());
    }

    #[test]
    fn walking_a_missing_guides_folder_makes_it_with_a_first_page() {
        let dir = std::env::temp_dir().join(format!("manual_docs_tree_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let tree = read_tree(&dir, &HashSet::new());
        let names: Vec<_> = tree.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["README.md"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The preview of the guide at `file` once its images are looked up.
    fn rewrite(file: &Path, markdown: &str) -> String {
        let folder = file.parent().unwrap();
        let images = relative_images(markdown)
            .into_iter()
            .map(|url| {
                let resolved = resolve_image(folder, &url);
                (url, resolved)
            })
            .collect();
        rewrite_image_urls(markdown, &images)
    }

    #[test]
    fn an_image_not_looked_up_yet_is_left_alone() {
        let md = "![x](a.png)";
        assert_eq!(rewrite_image_urls(md, &HashMap::new()), md);
        assert_eq!(relative_images(md), ["a.png"]);
    }

    #[test]
    fn image_rewrite_leaves_remote_and_missing_images_alone() {
        let root = temp_dir("img_missing");
        let file = root.join("doc.md");
        let md = "![a](https://x.test/a.png) ![b](http://x.test/b.png) ![c](file:///c.png) ![d](missing.png)";
        assert_eq!(rewrite(&file, md), md);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn image_rewrite_makes_existing_relative_images_file_urls() {
        let root = temp_dir("img_exists");
        fs::write(root.join("pic.png"), b"x").unwrap();
        let file = root.join("doc.md");
        let out = rewrite(&file, "before ![alt text](pic.png) after");
        assert!(out.starts_with("before ![alt text](file://"), "{out}");
        assert!(out.ends_with("pic.png) after"), "{out}");
        assert!(!out.contains('\\'), "{out}");
        let _ = fs::remove_dir_all(&root);
    }
}
