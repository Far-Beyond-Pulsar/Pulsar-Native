//! What a workspace edit does to the disk and to the open buffers.

use super::*;
use crate::error::{EditError, FileAction, LspError};
use serde_json::json;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

fn edit(start: (u32, u32), end: (u32, u32), text: &str) -> LspTextEdit {
    LspTextEdit {
        start,
        end,
        new_text: text.to_string(),
    }
}

#[test]
fn edits_apply_against_the_original_text_in_any_order() {
    let text = "let a = 1;\nlet b = 2;\n";
    let result = apply_text_edits(
        text,
        &[edit((1, 4), (1, 5), "bee"), edit((0, 4), (0, 5), "ay")],
    )
    .unwrap();
    assert_eq!(result, "let ay = 1;\nlet bee = 2;\n");
}

#[test]
fn columns_count_utf16_units() {
    // 'é' is one unit, '😀' is two.
    let text = "é😀x\n";
    let result = apply_text_edits(text, &[edit((0, 3), (0, 4), "Y")]).unwrap();
    assert_eq!(result, "é😀Y\n");
}

#[test]
fn inserts_at_one_position_keep_their_order_and_overlaps_are_refused() {
    let result = apply_text_edits(
        "ab",
        &[edit((0, 1), (0, 1), "1"), edit((0, 1), (0, 1), "2")],
    )
    .unwrap();
    assert_eq!(result, "a12b");
    let error = apply_text_edits(
        "abcd",
        &[edit((0, 0), (0, 3), ""), edit((0, 2), (0, 4), "")],
    )
    .unwrap_err();
    assert!(
        matches!(error, LspError::Edit(EditError::Overlap)),
        "{error:?}"
    );
    let error = apply_text_edits("abc", &[edit((5, 0), (5, 1), "")]).unwrap_err();
    assert!(
        matches!(error, LspError::Edit(EditError::LineOutOfRange { line: 5 })),
        "{error:?}"
    );
}

#[test]
fn a_reversed_edit_range_is_refused() {
    let error = apply_text_edits("abc", &[edit((0, 2), (0, 1), "x")]).unwrap_err();
    assert!(
        matches!(
            error,
            LspError::Edit(EditError::ReversedRange {
                start: (0, 2),
                end: (0, 1)
            })
        ),
        "{error:?}"
    );
}

#[test]
fn crlf_files_and_the_position_after_the_last_line() {
    let text = "a\r\nb\r\n";
    assert_eq!(
        apply_text_edits(text, &[edit((1, 0), (1, 1), "B")]).unwrap(),
        "a\r\nB\r\n"
    );
    assert_eq!(
        apply_text_edits(text, &[edit((2, 0), (2, 0), "c")]).unwrap(),
        "a\r\nb\r\nc"
    );
}

#[test]
fn a_workspace_edit_parses_changes_and_document_changes_with_resource_operations() {
    let simple = WorkspaceEdit::from_value(&json!({ "changes": { "file:///p/a.rs": [{
        "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } },
        "newText": "x"
    }]}}))
    .unwrap();
    assert_eq!(simple.changes.len(), 1);
    let rich = WorkspaceEdit::from_value(&json!({ "documentChanges": [
        { "kind": "create", "uri": "file:///p/n.rs", "options": { "ignoreIfExists": true } },
        { "textDocument": { "uri": "file:///p/n.rs", "version": null }, "edits": [] },
        { "kind": "rename", "oldUri": "file:///p/n.rs", "newUri": "file:///p/m.rs" },
        { "kind": "delete", "uri": "file:///p/old.rs" }
    ]}))
    .unwrap();
    assert_eq!(rich.changes.len(), 4);
    assert!(matches!(
        rich.changes[0],
        FileChange::Create {
            ignore_if_exists: true,
            ..
        }
    ));
    assert_eq!(rich.files().len(), 3);
    let error = WorkspaceEdit::from_value(
        &json!({ "documentChanges": [{ "kind": "explode", "uri": "x" }] }),
    )
    .unwrap_err();
    assert!(
        matches!(
            error,
            LspError::Edit(EditError::UnknownOperation { ref operation }) if operation == "explode"
        ),
        "{error:?}"
    );
    let error = WorkspaceEdit::from_value(&json!({ "documentChanges": [{ "kind": "create" }] }))
        .unwrap_err();
    assert!(
        matches!(
            error,
            LspError::Edit(EditError::MissingField { field: "uri" })
        ),
        "{error:?}"
    );
    let error =
        WorkspaceEdit::from_value(&json!({ "documentChanges": [{ "edits": [] }] })).unwrap_err();
    assert!(
        matches!(
            error,
            LspError::Edit(EditError::MissingField {
                field: "textDocument.uri"
            })
        ),
        "{error:?}"
    );
    let error =
        WorkspaceEdit::from_value(&json!({ "changes": { "file:///p/a.rs": {} } })).unwrap_err();
    assert!(
        matches!(error, LspError::Edit(EditError::EditsNotList)),
        "{error:?}"
    );
    let error =
        WorkspaceEdit::from_value(&json!({ "changes": { "file:///p/a.rs": [{ "range": {} }] } }))
            .unwrap_err();
    assert!(
        matches!(error, LspError::Edit(EditError::MalformedEdit { .. })),
        "{error:?}"
    );
}

/// What the editor was told happened on disk.
#[derive(Debug, PartialEq, Eq)]
enum Told {
    Renamed(PathBuf, PathBuf),
    Deleted(PathBuf),
}

/// An editor whose buffers follow renames and close on a delete.
struct FakeBuffers {
    open: RefCell<HashMap<String, String>>,
    applied: RefCell<Vec<(PathBuf, usize)>>,
    told: RefCell<Vec<Told>>,
}

impl FakeBuffers {
    fn with(open: &[(&Path, &str)]) -> Self {
        let open = open
            .iter()
            .map(|(path, text)| (path_key(path), text.to_string()))
            .collect();
        Self {
            open: RefCell::new(open),
            applied: RefCell::default(),
            told: RefCell::default(),
        }
    }

    /// The open buffers by [`path_key`], sorted.
    fn texts(&self) -> Vec<(String, String)> {
        let mut texts: Vec<_> = self.open.borrow().clone().into_iter().collect();
        texts.sort();
        texts
    }

    /// Take out the buffers at or under `path`, with what follows it in
    /// their keys.
    fn take_under(&self, path: &Path) -> Vec<(String, String)> {
        let folder = path_key(path);
        let mut open = self.open.borrow_mut();
        let (under, rest) = open.drain().partition(|(key, _)| {
            key.strip_prefix(&folder)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        });
        *open = rest;
        let under: HashMap<String, String> = under;
        under
            .into_iter()
            .map(|(key, text)| (key[folder.len()..].to_string(), text))
            .collect()
    }
}

impl BufferEdits<()> for FakeBuffers {
    fn text(&self, path: &Path, _: &mut ()) -> Option<String> {
        self.open.borrow().get(&path_key(path)).cloned()
    }

    fn apply(&self, path: &Path, edits: &[LspTextEdit], _: &mut ()) -> Result<(), String> {
        let key = path_key(path);
        let text = self.open.borrow().get(&key).cloned().ok_or("not open")?;
        let updated = apply_text_edits(&text, edits).map_err(|e| e.to_string())?;
        self.open.borrow_mut().insert(key, updated);
        self.applied
            .borrow_mut()
            .push((path.to_path_buf(), edits.len()));
        Ok(())
    }

    fn renamed(&self, from: &Path, to: &Path, _: &mut ()) {
        for (rest, text) in self.take_under(from) {
            let key = format!("{}{rest}", path_key(to));
            self.open.borrow_mut().insert(key, text);
        }
        let told = Told::Renamed(from.to_path_buf(), to.to_path_buf());
        self.told.borrow_mut().push(told);
    }

    fn deleted(&self, path: &Path, _: &mut ()) {
        self.take_under(path);
        self.told
            .borrow_mut()
            .push(Told::Deleted(path.to_path_buf()));
    }
}

fn temp(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pulsar_lsp_edit_{label}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Open buffers take the edit in the buffer (one call per file); closed
/// files change on disk; resource operations run; a bad edit anywhere
/// refuses everything before any file is touched.
#[test]
fn open_buffers_closed_files_and_resource_operations_in_one_edit() {
    let dir = temp("apply");
    let on_disk = dir.join("disk.rs");
    let in_buffer = dir.join("buffer.rs");
    std::fs::write(&on_disk, "let x = 1;\n").unwrap();
    std::fs::write(&in_buffer, "stale on disk\n").unwrap();
    let buffers = FakeBuffers::with(&[(&in_buffer, "let y = 2;\n")]);
    let renamed = dir.join("renamed.rs");
    let workspace = WorkspaceEdit {
        changes: vec![
            FileChange::Edit {
                path: on_disk.clone(),
                edits: vec![edit((0, 4), (0, 5), "xx")],
            },
            FileChange::Edit {
                path: in_buffer.clone(),
                edits: vec![edit((0, 4), (0, 5), "yy"), edit((0, 8), (0, 9), "3")],
            },
            FileChange::Create {
                path: dir.join("new.rs"),
                overwrite: false,
                ignore_if_exists: false,
            },
            FileChange::Rename {
                from: on_disk.clone(),
                to: renamed.clone(),
                overwrite: false,
                ignore_if_exists: false,
            },
        ],
    };
    let applied = apply_workspace_edit(&workspace, Some(&buffers), &mut ()).unwrap();
    assert_eq!(applied.edited_buffers, std::slice::from_ref(&in_buffer));
    assert_eq!(
        buffers.applied.borrow().as_slice(),
        [(in_buffer.clone(), 2)],
        "both edits of the file are one buffer call (one undo group)"
    );
    assert_eq!(
        buffers.open.borrow()[&path_key(&in_buffer)],
        "let yy = 3;\n"
    );
    assert_eq!(
        std::fs::read_to_string(&in_buffer).unwrap(),
        "stale on disk\n",
        "the buffer was not written behind the editor's back"
    );
    assert!(dir.join("new.rs").exists());
    assert!(!on_disk.exists());
    assert_eq!(std::fs::read_to_string(&renamed).unwrap(), "let xx = 1;\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bad_edit_refuses_the_whole_change_before_anything_is_written() {
    let dir = temp("refuse");
    let good = dir.join("good.rs");
    let bad = dir.join("bad.rs");
    std::fs::write(&good, "abc\n").unwrap();
    std::fs::write(&bad, "abc\n").unwrap();
    let workspace = WorkspaceEdit {
        changes: vec![
            FileChange::Edit {
                path: good.clone(),
                edits: vec![edit((0, 0), (0, 1), "Z")],
            },
            FileChange::Edit {
                path: bad,
                edits: vec![edit((9, 0), (9, 1), "Z")],
            },
        ],
    };
    let error = apply_workspace_edit::<()>(&workspace, None, &mut ()).unwrap_err();
    assert!(
        matches!(error, LspError::Edit(EditError::LineOutOfRange { line: 9 })),
        "{error:?}"
    );
    assert_eq!(std::fs::read_to_string(&good).unwrap(), "abc\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_file_is_a_file_read_error() {
    let dir = temp("missing_file");
    let missing = dir.join("missing.rs");
    let workspace = WorkspaceEdit {
        changes: vec![change(&missing, &[edit((0, 0), (0, 0), "x")])],
    };
    let error = apply_workspace_edit::<()>(&workspace, None, &mut ()).unwrap_err();
    assert!(
        matches!(
            error,
            LspError::File {
                action: FileAction::Read,
                ref path,
                ..
            } if path == &missing
        ),
        "{error:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_buffer_error_from_the_editor_names_the_file() {
    struct Refusing;
    impl BufferEdits<()> for Refusing {
        fn text(&self, _: &Path, _: &mut ()) -> Option<String> {
            Some("abc".to_string())
        }
        fn apply(&self, _: &Path, _: &[LspTextEdit], _: &mut ()) -> Result<(), String> {
            Err("the editor refused".to_string())
        }
    }
    let path = PathBuf::from("/p/a.rs");
    let workspace = WorkspaceEdit {
        changes: vec![change(&path, &[edit((0, 0), (0, 0), "x")])],
    };
    let error = apply_workspace_edit(&workspace, Some(&Refusing), &mut ()).unwrap_err();
    assert!(
        matches!(
            error,
            LspError::Edit(EditError::Buffer { ref path, ref message })
                if path == &PathBuf::from("/p/a.rs") && message == "the editor refused"
        ),
        "{error:?}"
    );
}

#[test]
fn two_steps_on_one_file_compose() {
    let dir = temp("compose");
    let file = dir.join("f.rs");
    std::fs::write(&file, "abc").unwrap();
    let workspace = WorkspaceEdit {
        changes: vec![
            FileChange::Edit {
                path: file.clone(),
                edits: vec![edit((0, 0), (0, 1), "A")],
            },
            FileChange::Edit {
                path: file.clone(),
                edits: vec![edit((0, 3), (0, 3), "!")],
            },
        ],
    };
    apply_workspace_edit::<()>(&workspace, None, &mut ()).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "Abc!");
    let _ = std::fs::remove_dir_all(&dir);
}

fn change(path: &Path, edits: &[LspTextEdit]) -> FileChange {
    FileChange::Edit {
        path: path.to_path_buf(),
        edits: edits.to_vec(),
    }
}

fn rename(from: &Path, to: &Path, overwrite: bool) -> FileChange {
    FileChange::Rename {
        from: from.to_path_buf(),
        to: to.to_path_buf(),
        overwrite,
        ignore_if_exists: false,
    }
}

fn create(path: &Path, overwrite: bool) -> FileChange {
    FileChange::Create {
        path: path.to_path_buf(),
        overwrite,
        ignore_if_exists: false,
    }
}

fn delete(path: &Path) -> FileChange {
    FileChange::Delete {
        path: path.to_path_buf(),
        ignore_if_not_exists: false,
    }
}

fn apply(changes: Vec<FileChange>, buffers: &FakeBuffers) -> Applied {
    apply_workspace_edit(&WorkspaceEdit { changes }, Some(buffers), &mut ()).unwrap()
}

/// Every file under `dir` with its text, named as the disk spells it.
fn files_in(dir: &Path) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                files.insert(named(dir, &path), std::fs::read_to_string(&path).unwrap());
            }
        }
    }
    files
}

fn named(dir: &Path, path: &Path) -> String {
    let name = path.strip_prefix(dir).unwrap();
    name.to_string_lossy().replace('\\', "/")
}

fn tree(files: &[(&str, &str)]) -> BTreeMap<String, String> {
    files
        .iter()
        .map(|(name, text)| (name.to_string(), text.to_string()))
        .collect()
}

/// Why `changes` is refused; nothing on disk or in a buffer may have changed.
fn refusal(changes: Vec<FileChange>, dir: &Path, buffers: &FakeBuffers) -> LspError {
    let before = (files_in(dir), buffers.open.borrow().clone());
    let error =
        apply_workspace_edit(&WorkspaceEdit { changes }, Some(buffers), &mut ()).unwrap_err();
    assert_eq!(before, (files_in(dir), buffers.open.borrow().clone()));
    assert!(buffers.applied.borrow().is_empty());
    assert!(buffers.told.borrow().is_empty());
    error
}

#[test]
fn an_edit_after_a_rename_goes_to_the_open_buffer_under_its_new_name() {
    let dir = temp("rename_open");
    let (old, new) = (dir.join("old.rs"), dir.join("new.rs"));
    std::fs::write(&old, "saved\n").unwrap();
    let buffers = FakeBuffers::with(&[(&old, "typed\n")]);
    let applied = apply(
        vec![
            change(&old, &[edit((0, 0), (0, 0), "1 ")]),
            rename(&old, &new, false),
            change(&new, &[edit((0, 0), (0, 0), "2 ")]),
        ],
        &buffers,
    );
    assert_eq!(applied.edited_buffers, [old.clone(), new.clone()]);
    assert!(applied.written_files.is_empty());
    assert_eq!(files_in(&dir), tree(&[("new.rs", "saved\n")]));
    assert_eq!(
        buffers.texts(),
        [(path_key(&new), "2 1 typed\n".to_string())]
    );
    assert_eq!(*buffers.told.borrow(), [Told::Renamed(old, new)]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_files_of_a_renamed_folder_follow_it() {
    let dir = temp("rename_folder");
    let (old, new) = (dir.join("old"), dir.join("new"));
    let beside = dir.join("old2").join("c.rs");
    std::fs::create_dir_all(old.join("sub")).unwrap();
    std::fs::create_dir_all(dir.join("old2")).unwrap();
    std::fs::write(old.join("sub").join("a.rs"), "saved\n").unwrap();
    std::fs::write(old.join("b.rs"), "b\n").unwrap();
    std::fs::write(&beside, "c\n").unwrap();
    let buffers = FakeBuffers::with(&[(&old.join("sub").join("a.rs"), "typed\n")]);
    let open = new.join("sub").join("a.rs");
    let applied = apply(
        vec![
            change(&old.join("b.rs"), &[edit((0, 0), (0, 0), "1 ")]),
            rename(&old, &new, false),
            change(&open, &[edit((0, 0), (0, 0), "x ")]),
            change(&new.join("b.rs"), &[edit((0, 0), (0, 0), "2 ")]),
            change(&beside, &[edit((0, 0), (0, 0), "3 ")]),
        ],
        &buffers,
    );
    assert_eq!(applied.edited_buffers, std::slice::from_ref(&open));
    assert_eq!(
        files_in(&dir),
        tree(&[
            ("new/b.rs", "2 1 b\n"),
            ("new/sub/a.rs", "saved\n"),
            ("old2/c.rs", "3 c\n"),
        ])
    );
    assert_eq!(
        buffers.texts(),
        [(path_key(&open), "x typed\n".to_string())]
    );
    assert_eq!(*buffers.told.borrow(), [Told::Renamed(old, new)]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_open_files_swap_names_through_a_third() {
    let dir = temp("swap");
    let (a, b, spare) = (dir.join("a.rs"), dir.join("b.rs"), dir.join("spare.rs"));
    std::fs::write(&a, "a\n").unwrap();
    std::fs::write(&b, "b\n").unwrap();
    let buffers = FakeBuffers::with(&[(&a, "a\n"), (&b, "b\n")]);
    apply(
        vec![
            rename(&a, &spare, false),
            rename(&b, &a, false),
            rename(&spare, &b, false),
            change(&a, &[edit((0, 0), (0, 0), "now a, was ")]),
        ],
        &buffers,
    );
    assert_eq!(files_in(&dir), tree(&[("a.rs", "b\n"), ("b.rs", "a\n")]));
    assert_eq!(
        buffers.texts(),
        [
            (path_key(&a), "now a, was b\n".to_string()),
            (path_key(&b), "a\n".to_string()),
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rename_does_not_replace_unsaved_changes() {
    let dir = temp("replace_unsaved");
    let (from, to) = (dir.join("from.rs"), dir.join("to.rs"));
    let (folder, inside) = (dir.join("folder"), dir.join("folder").join("in.rs"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(&from, "from\n").unwrap();
    std::fs::write(&to, "to\n").unwrap();
    std::fs::write(&inside, "in\n").unwrap();

    let buffers = FakeBuffers::with(&[(&to, "typed\n"), (&inside, "typed\n")]);
    let error = refusal(vec![rename(&from, &to, true)], &dir, &buffers);
    assert!(
        matches!(
            error,
            LspError::Edit(EditError::UnsavedChanges { ref path }) if path == &to
        ),
        "{error:?}"
    );
    let error = refusal(vec![rename(&from, &folder, true)], &dir, &buffers);
    assert!(
        matches!(
            error,
            LspError::Edit(EditError::UnsavedChanges { ref path }) if path == &inside
        ),
        "{error:?}"
    );

    // A buffer that is saved, but not after an edit of the same plan.
    let buffers = FakeBuffers::with(&[(&to, "to\n")]);
    let edited = vec![
        change(&to, &[edit((0, 0), (0, 0), "x")]),
        rename(&from, &to, true),
    ];
    let error = refusal(edited, &dir, &buffers);
    assert!(
        matches!(
            error,
            LspError::Edit(EditError::UnsavedChanges { ref path }) if path == &to
        ),
        "{error:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rename_onto_a_saved_open_file_closes_that_one_first() {
    let dir = temp("replace_saved");
    let (from, to) = (dir.join("from.rs"), dir.join("to.rs"));
    std::fs::write(&from, "from\n").unwrap();
    std::fs::write(&to, "to\n").unwrap();
    let buffers = FakeBuffers::with(&[(&from, "typed\n"), (&to, "to\n")]);
    let error = refusal(vec![rename(&from, &to, false)], &dir, &buffers);
    assert!(
        matches!(
            error,
            LspError::Edit(EditError::AlreadyExists { ref path }) if path == &to
        ),
        "{error:?}"
    );
    apply(
        vec![
            rename(&from, &to, true),
            change(&to, &[edit((0, 0), (0, 0), "x ")]),
        ],
        &buffers,
    );
    assert_eq!(files_in(&dir), tree(&[("to.rs", "from\n")]));
    assert_eq!(buffers.texts(), [(path_key(&to), "x typed\n".to_string())]);
    assert_eq!(
        *buffers.told.borrow(),
        [Told::Deleted(to.clone()), Told::Renamed(from, to)]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// On a disk that ignores case the new name "exists": it is the file itself.
#[test]
fn a_rename_that_only_changes_case_keeps_the_file() {
    for overwrite in [false, true] {
        let dir = temp(&format!("case_{overwrite}"));
        let (old, new) = (dir.join("Name.rs"), dir.join("name.rs"));
        std::fs::write(&old, "saved\n").unwrap();
        let buffers = FakeBuffers::with(&[(&old, "typed\n")]);
        apply(
            vec![
                rename(&old, &new, overwrite),
                change(&new, &[edit((0, 0), (0, 0), "x ")]),
            ],
            &buffers,
        );
        assert_eq!(files_in(&dir), tree(&[("name.rs", "saved\n")]));
        assert_eq!(buffers.texts(), [(path_key(&new), "x typed\n".to_string())]);
        assert_eq!(*buffers.told.borrow(), [Told::Renamed(old, new)]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_name_is_free_once_its_file_moved_away() {
    let dir = temp("moved_away");
    let (old, new) = (dir.join("old.rs"), dir.join("new.rs"));
    std::fs::write(&old, "a\n").unwrap();
    let buffers = FakeBuffers::with(&[]);
    let start = || {
        vec![
            change(&old, &[edit((0, 0), (0, 0), "x ")]),
            rename(&old, &new, false),
        ]
    };
    let moved = refusal(
        {
            let mut changes = start();
            changes.push(change(&old, &[]));
            changes
        },
        &dir,
        &buffers,
    );
    assert!(
        matches!(
            moved,
            LspError::Edit(EditError::DeletedOrMoved { ref path }) if path == &old
        ),
        "{moved:?}"
    );
    let absent = refusal(
        {
            let mut changes = start();
            changes.push(rename(&old, &dir.join("other.rs"), false));
            changes
        },
        &dir,
        &buffers,
    );
    assert!(
        matches!(
            absent,
            LspError::Edit(EditError::DoesNotExist { ref path }) if path == &old
        ),
        "{absent:?}"
    );
    let absent = refusal(
        {
            let mut changes = start();
            changes.push(delete(&old));
            changes
        },
        &dir,
        &buffers,
    );
    assert!(
        matches!(
            absent,
            LspError::Edit(EditError::DoesNotExist { ref path }) if path == &old
        ),
        "{absent:?}"
    );
    let mut changes = start();
    changes.push(create(&old, false));
    changes.push(change(&old, &[edit((0, 0), (0, 0), "new\n")]));
    apply(changes, &buffers);
    assert_eq!(
        files_in(&dir),
        tree(&[("new.rs", "x a\n"), ("old.rs", "new\n")])
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_second_edit_of_an_open_buffer_is_checked_against_the_first_ones_result() {
    let dir = temp("two_edits");
    let file = dir.join("f.rs");
    std::fs::write(&file, "0\n1\n2\n3\n4\n5\n").unwrap();
    let buffers = FakeBuffers::with(&[(&file, "0\n1\n2\n3\n4\n5\n")]);
    let shorten = || change(&file, &[edit((0, 0), (5, 0), "")]);
    let error = refusal(
        vec![shorten(), change(&file, &[edit((5, 0), (5, 1), "five")])],
        &dir,
        &buffers,
    );
    assert!(
        matches!(error, LspError::Edit(EditError::LineOutOfRange { line: 5 })),
        "{error:?}"
    );
    let applied = apply(
        vec![shorten(), change(&file, &[edit((0, 0), (0, 1), "five")])],
        &buffers,
    );
    assert_eq!(applied.edited_buffers, std::slice::from_ref(&file));
    assert_eq!(buffers.texts(), [(path_key(&file), "five\n".to_string())]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_create_does_not_empty_an_open_file() {
    let dir = temp("create_open");
    let (open, closed) = (dir.join("open.rs"), dir.join("closed.rs"));
    std::fs::write(&open, "open\n").unwrap();
    std::fs::write(&closed, "closed\n").unwrap();
    let buffers = FakeBuffers::with(&[(&open, "open\n")]);
    let moved = dir.join("moved.rs");
    let error = refusal(vec![create(&open, true)], &dir, &buffers);
    assert!(
        matches!(
            error,
            LspError::Edit(EditError::OpenWouldBeEmptied { ref path }) if path == &open
        ),
        "{error:?}"
    );
    let error = refusal(
        vec![rename(&open, &moved, false), create(&moved, true)],
        &dir,
        &buffers,
    );
    assert!(
        matches!(
            error,
            LspError::Edit(EditError::OpenWouldBeEmptied { ref path }) if path == &moved
        ),
        "{error:?}"
    );
    apply(vec![create(&closed, true)], &buffers);
    assert_eq!(
        files_in(&dir),
        tree(&[("closed.rs", ""), ("open.rs", "open\n")])
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_editor_is_told_of_deleted_files_and_folders() {
    let dir = temp("delete");
    let (file, folder) = (dir.join("a.rs"), dir.join("folder"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(&file, "a\n").unwrap();
    std::fs::write(folder.join("b.rs"), "b\n").unwrap();
    let buffers = FakeBuffers::with(&[(&file, "a\n"), (&folder.join("b.rs"), "b\n")]);
    let error = refusal(
        vec![delete(&folder), change(&folder.join("b.rs"), &[])],
        &dir,
        &buffers,
    );
    assert!(
        matches!(
            error,
            LspError::Edit(EditError::DeletedOrMoved { ref path })
                if path == &folder.join("b.rs")
        ),
        "{error:?}"
    );
    apply(vec![delete(&file), delete(&folder)], &buffers);
    assert!(files_in(&dir).is_empty());
    assert!(buffers.texts().is_empty());
    assert_eq!(
        *buffers.told.borrow(),
        [Told::Deleted(file), Told::Deleted(folder)]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_folder_does_not_move_into_itself_or_over_its_parent() {
    let dir = temp("into_itself");
    let (outer, inner) = (dir.join("outer"), dir.join("outer").join("inner"));
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(inner.join("a.rs"), "a\n").unwrap();
    let buffers = FakeBuffers::with(&[]);
    for change in [
        rename(&outer, &inner.join("deeper"), false),
        rename(&inner, &outer, true),
    ] {
        let error = refusal(vec![change], &dir, &buffers);
        assert!(
            matches!(
                error,
                LspError::Edit(EditError::NestedMove { ref from, ref to })
                    if (from == &outer && to == &inner.join("deeper"))
                        || (from == &inner && to == &outer)
            ),
            "{error:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A host that keeps the default `renamed`: its buffer stays under the old
/// name, so the text it would hold goes to the renamed file.
#[test]
fn an_edit_after_a_rename_the_editor_did_not_follow_is_written_to_disk() {
    struct Unmoved(PathBuf);
    impl BufferEdits<()> for Unmoved {
        fn text(&self, path: &Path, _: &mut ()) -> Option<String> {
            (path == self.0).then(|| "typed\n".to_string())
        }
        fn apply(&self, path: &Path, _: &[LspTextEdit], _: &mut ()) -> Result<(), String> {
            Err(format!("{} is not open", path.display()))
        }
    }
    let dir = temp("unmoved");
    let (old, new) = (dir.join("old.rs"), dir.join("new.rs"));
    std::fs::write(&old, "saved\n").unwrap();
    let workspace = WorkspaceEdit {
        changes: vec![
            rename(&old, &new, false),
            change(&new, &[edit((0, 0), (0, 0), "x ")]),
        ],
    };
    let applied = apply_workspace_edit(&workspace, Some(&Unmoved(old)), &mut ()).unwrap();
    assert_eq!(applied.written_files, [new]);
    assert_eq!(files_in(&dir), tree(&[("new.rs", "x typed\n")]));
    let _ = std::fs::remove_dir_all(&dir);
}
