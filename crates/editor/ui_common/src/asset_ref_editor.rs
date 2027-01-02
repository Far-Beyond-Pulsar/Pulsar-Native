//! The reflected editor for a typed asset reference (`Option<AssetRef<K>>`):
//! the shared searchable picker restricted to the kind's file extension, a
//! clear button, and what the kind's editor says about the chosen file
//! ([`Describe`]). Each kind's editor attaches it to its reference types
//! (the animation plugin's Skeletal Mesh and Animation Graph slots).
//!
//! What a kind says about the file is read in an editor task: the rows on
//! screen stay until the new ones arrive, and are read again when the file or
//! the project's asset links change.

use crate::asset_picker::{AssetPickedEvent, AssetPicker, AssetQuery, LinkLookup};
use crate::in_task::InTask as _;
use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{prelude::*, *};
use pulsar_reflection::prims::style;
use pulsar_reflection::{AssetKind, AssetRef, BoundPropertyEditor, PropertyEditorArgs};
use std::path::{Path, PathBuf};
use ui::button::{Button, ButtonVariants as _};
use ui::{h_flex, v_flex, ActiveTheme, Sizable};

/// What an editor says about the chosen asset, beyond its name: rows of
/// (label, value) from the chosen file and the project root. Runs in an editor
/// task, so it may read them.
pub type Describe = fn(&Path, &Path) -> Vec<(&'static str, String)>;

struct AssetRefEditor<K: AssetKind> {
    label: String,
    id_prefix: String,
    prop_name: String,
    empty_text: &'static str,
    picker: Entity<AssetPicker>,
    path: String,
    /// Finds `path` from the reference, off the UI thread.
    link: LinkLookup,
    details: Entity<Details>,
    write_back: pulsar_reflection::PropertyWriteBack,
    _subscriptions: Vec<Subscription>,
    _kind: std::marker::PhantomData<fn() -> K>,
}

fn project_root() -> Option<PathBuf> {
    engine_state::get_project_path().map(PathBuf::from)
}

type Rows = Vec<(&'static str, String)>;

/// A chosen file and the project it is in.
#[derive(Clone, PartialEq, Eq)]
struct Chosen {
    file: PathBuf,
    root: PathBuf,
}

/// The rows [`Describe`] gives for the chosen file.
struct Details {
    describe: Describe,
    /// The last rows read: of the previous file until those of `chosen` arrive.
    rows: Rows,
    chosen: Option<Chosen>,
    /// [`engine_fs::asset_link_generation`] when the read in `load` started: a
    /// row may name a linked asset, which can move without this file changing.
    links: u64,
    /// The read in flight. Dropping it drops its result.
    load: Option<Task<()>>,
    /// The file or a link changed while `load` was reading.
    stale: bool,
    watch: Option<(engine_fs::watchers::FileWatch, Task<()>)>,
}

impl Details {
    fn new(describe: Describe) -> Self {
        Self {
            describe,
            rows: Vec::new(),
            chosen: None,
            links: 0,
            load: None,
            stale: false,
            watch: None,
        }
    }

    /// Say which file the rows are about. Called on every render: it compares
    /// and starts a read, and never reads anything itself.
    fn show(&mut self, chosen: Option<Chosen>, cx: &mut Context<Self>) {
        if self.chosen != chosen {
            self.chosen = chosen;
            // A read of the previous file must not land on this one.
            self.load = None;
            self.stale = false;
            self.watch = self
                .chosen
                .as_ref()
                .map(|chosen| Self::watch(&chosen.file, cx));
            if self.chosen.is_none() {
                self.rows.clear();
            }
            self.refresh(cx);
        } else if self.chosen.is_some() && self.links != engine_fs::asset_link_generation() {
            self.refresh(cx);
        }
    }

    /// Read the rows again. A read already in flight is left to finish and
    /// repeated after it, so a stream of changes cannot keep the rows from
    /// ever arriving.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.links = engine_fs::asset_link_generation();
        if self.load.is_some() {
            self.stale = true;
            return;
        }
        let Some(Chosen { file, root }) = self.chosen.clone() else {
            return;
        };
        let describe = self.describe;
        self.load = Some(cx.in_task(
            TaskDescription::new("Read asset details", "assets", TaskDuration::Short),
            move |_| describe(&file, &root),
            |this: &mut Self, rows, cx| {
                this.load = None;
                this.rows = rows;
                if std::mem::take(&mut this.stale) {
                    this.refresh(cx);
                }
                cx.notify();
            },
        ));
    }

    fn watch(file: &Path, cx: &mut Context<Self>) -> (engine_fs::watchers::FileWatch, Task<()>) {
        let (changed, changes) = smol::channel::bounded(1);
        // Full means a change is already waiting to be read.
        let watch = engine_fs::watchers::watch_file(file.to_path_buf(), move || {
            let _ = changed.try_send(());
        });
        let listen = cx.spawn(async move |this, cx| {
            while changes.recv().await.is_ok() {
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        (watch, listen)
    }
}

impl<K: AssetKind> AssetRefEditor<K> {
    fn new(
        args: &PropertyEditorArgs<'_>,
        empty_text: &'static str,
        describe: Describe,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let value = args
            .current_value
            .downcast_ref::<Option<AssetRef<K>>>()
            .cloned()
            .flatten();
        let picker = cx.new(|cx| {
            AssetPicker::new(
                String::new(),
                Vec::new(),
                project_root(),
                AssetQuery::for_kind::<K>(),
                window,
                cx,
            )
        });
        let details = cx.new(|_| Details::new(describe));
        let redraw = cx.observe(&details, |_, _, cx| cx.notify());
        let subscriptions = vec![
            redraw,
            cx.subscribe_in(
                &picker,
                window,
                |this: &mut Self, picker, _event: &AssetPickedEvent, window, cx| {
                    let selected = picker.read(cx).selected_path().to_owned();
                    this.link.cancel();
                    if this.path == selected {
                        return;
                    }
                    let Some(reference) = picker.read(cx).selected_or_create_asset_ref::<K>()
                    else {
                        // a file of another kind, or one the project index cannot id
                        picker.update(cx, |picker, _| picker.set_selected_path(this.path.clone()));
                        return;
                    };
                    this.path = selected;
                    (this.write_back)(Box::new(Some(reference)), window, cx);
                    cx.notify();
                },
            ),
        ];
        let mut editor = Self {
            label: args.display_name.to_owned(),
            id_prefix: args.id_prefix.to_owned(),
            prop_name: args.prop_name.to_owned(),
            empty_text,
            picker,
            path: String::new(),
            link: LinkLookup::default(),
            details,
            write_back: args.write_back.clone(),
            _subscriptions: subscriptions,
            _kind: std::marker::PhantomData,
        };
        editor.set_value(&value, cx);
        editor
    }

    fn set_value(&mut self, value: &Option<AssetRef<K>>, cx: &mut Context<Self>) {
        let (Some(reference), Some(root)) = (value.as_ref(), project_root()) else {
            self.link.cancel();
            self.show_path(String::new(), cx);
            return;
        };
        let found = self.link.follow(
            &root,
            K::KIND,
            reference.as_str(),
            cx,
            |this: &mut Self, path, cx| {
                this.link.finish();
                this.show_path(path, cx);
                // The "Loading…" label goes even when the path did not change.
                cx.notify();
            },
        );
        if let Some(path) = found {
            self.show_path(path, cx);
        }
    }

    fn show_path(&mut self, path: String, cx: &mut Context<Self>) {
        if self.path == path {
            return;
        }
        self.path = path.clone();
        self.picker
            .update(cx, |picker, _| picker.set_selected_path(path));
        cx.notify();
    }
}

impl<K: AssetKind> Render for AssetRefEditor<K> {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let display = if self.path.is_empty() && self.link.pending() {
            "Loading…".to_owned()
        } else if self.path.is_empty() {
            self.empty_text.to_owned()
        } else {
            Path::new(&self.path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(&self.path)
                .to_owned()
        };
        let chosen = project_root()
            .filter(|_| !self.path.is_empty())
            .map(|root| Chosen {
                // A picked path may be relative to the project.
                file: root.join(&self.path),
                root,
            });
        let details = self.details.update(cx, |details, cx| {
            details.show(chosen, cx);
            details.rows.clone()
        });
        let picker = self.picker.clone();
        let clear_enabled = !self.path.is_empty();
        let id = format!("{}-{}-{}", K::KIND, self.id_prefix, self.prop_name);
        let clear_id = format!("{id}-clear");
        let picker_for_clear = self.picker.clone();
        let write_back = self.write_back.clone();
        let entity = cx.entity();
        let muted = cx.theme().muted_foreground;

        let control = h_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .items_center()
            .child(AssetPicker::control(
                picker,
                format!("{id}-picker"),
                Corner::BottomLeft,
                Button::new(format!("{id}-btn")).xsmall().ghost(),
                display,
            ))
            .when(clear_enabled, |row| {
                row.child(
                    Button::new(clear_id)
                        .label("Clear")
                        .xsmall()
                        .ghost()
                        .tooltip("Remove the reference")
                        .on_click(move |_, window, cx| {
                            picker_for_clear
                                .update(cx, |picker, _| picker.set_selected_path(String::new()));
                            entity.update(cx, |this, cx| {
                                this.link.cancel();
                                this.path.clear();
                                cx.notify();
                            });
                            write_back(Box::new(None::<AssetRef<K>>), window, cx);
                        }),
                )
            });
        let row = style::property_row(&self.label, control, cx);
        let details: Vec<_> = details
            .into_iter()
            .map(|(name, value)| {
                let value = style::mono().text_color(muted).child(value);
                style::property_row(name, value, cx)
            })
            .collect();
        v_flex().w_full().child(row).children(details)
    }
}

/// No rows beyond the asset's name.
pub fn no_details(_: &Path, _: &Path) -> Vec<(&'static str, String)> {
    Vec::new()
}

/// A property editor for an `Option<AssetRef<K>>` property: the searchable
/// picker restricted to `K`'s files, a clear button and, below, what
/// `describe` says about the chosen file. A kind's editor registers it for
/// its reference types (`pulsar_reflection::UiPropertyEditorHint`).
pub fn asset_ref_editor<K: AssetKind>(
    args: &PropertyEditorArgs<'_>,
    empty_text: &'static str,
    describe: Describe,
    window: &mut Window,
    cx: &mut App,
) -> BoundPropertyEditor {
    let entity = cx.new(|cx| AssetRefEditor::<K>::new(args, empty_text, describe, window, cx));
    BoundPropertyEditor::new(
        entity,
        |editor: &mut AssetRefEditor<K>, value: &Option<AssetRef<K>>, _window, cx| {
            editor.set_value(value, cx)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::{Chosen, Details, Rows};
    use editor_task_queue::{blocking_snapshots, register_current_thread, ThreadRole, ThreadSpec};
    use gpui::{AppContext as _, Entity, TestAppContext};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    /// Holds back the read of a file named `slow` until a test lets it go.
    static SLOW: AtomicBool = AtomicBool::new(false);
    static SLOW_DONE: AtomicBool = AtomicBool::new(false);

    /// The file's text, read the way a kind's editor reads its asset.
    fn text(file: &Path, _: &Path) -> Rows {
        let slow = file.file_name().is_some_and(|name| name == "slow");
        while slow && SLOW.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        let text = engine_fs::virtual_fs::read_file(file).unwrap_or_default();
        if slow {
            SLOW_DONE.store(true, Ordering::SeqCst);
        }
        vec![("Text", String::from_utf8_lossy(&text).into_owned())]
    }

    fn rows(details: &Entity<Details>, cx: &TestAppContext) -> String {
        details.read_with(cx, |details, _| {
            details
                .rows
                .iter()
                .map(|(_, value)| value.as_str())
                .collect()
        })
    }

    fn wait_for(details: &Entity<Details>, expected: &str, cx: &mut TestAppContext) {
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            let shown = rows(details, cx);
            if shown == expected {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "waited for {expected:?}, shown {shown:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[gpui::test]
    fn details_are_read_off_the_ui_thread_and_follow_the_file(cx: &mut TestAppContext) {
        let _ui = register_current_thread(ThreadSpec::new("test-ui", ThreadRole::Main));
        cx.executor().allow_parking();

        let dir = std::env::temp_dir().join(format!("asset_details_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The watcher reports resolved paths.
        let dir = engine_fs::virtual_fs::canonicalize(&dir).unwrap();
        std::fs::write(dir.join("first"), "first").unwrap();
        std::fs::write(dir.join("slow"), "slow").unwrap();
        std::fs::write(dir.join("second"), "second").unwrap();
        // The project's index watches its files.
        engine_fs::open_project_file_index(&dir).unwrap().unwrap();
        let chosen = |name: &str| {
            Some(Chosen {
                file: dir.join(name),
                root: dir.clone(),
            })
        };
        let blocked = || {
            blocking_snapshots()
                .iter()
                .filter(|site| site.location.file().ends_with("asset_ref_editor.rs"))
                .map(|site| site.count)
                .sum::<u64>()
        };

        let details = cx.new(|_| Details::new(text));
        let before = blocked();
        details.update(cx, |details, cx| details.show(chosen("first"), cx));
        wait_for(&details, "first", cx);
        assert_eq!(blocked(), before, "the file is read in a task");

        // Choose a file that is slow to read: the last rows stay.
        SLOW.store(true, Ordering::SeqCst);
        details.update(cx, |details, cx| details.show(chosen("slow"), cx));
        cx.run_until_parked();
        assert_eq!(rows(&details, cx), "first");

        // Choose another before it arrives: the late answer is dropped.
        details.update(cx, |details, cx| details.show(chosen("second"), cx));
        wait_for(&details, "second", cx);
        SLOW.store(false, Ordering::SeqCst);
        while !SLOW_DONE.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
        assert_eq!(rows(&details, cx), "second");

        // The file changes on disk, with no one choosing anything.
        std::fs::write(dir.join("second"), "changed").unwrap();
        wait_for(&details, "changed", cx);

        details.update(cx, |details, cx| details.show(None, cx));
        assert_eq!(rows(&details, cx), "");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
