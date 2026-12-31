//! The strip over the editor while this copy of a multi-user project may not
//! be changed: not connected to its host, not yet synced with it, or the host
//! lets this participant only look. Opened
//! without its host, it offers the way out, after a confirmation.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use engine_fs::sync_status::{SessionPhase, SyncStatusStore};
use gpui::prelude::*;
use gpui::*;
use ui::{
    button::{Button, ButtonVariant},
    h_flex,
    modal::ModalButtonProps,
    v_flex, ActiveTheme as _, ContextModal as _, Icon, IconName, Sizable as _,
};
use ui_common::chrome;

use super::kit;
use super::notices::{OverruledNotices, Reveal};

/// The open project's folder.
pub(crate) type ProjectRoot = Rc<dyn Fn() -> Option<PathBuf>>;
/// Make a participant's copy an ordinary project.
type Forget = Rc<dyn Fn(&Path) -> Result<(), String>>;

/// Draws nothing while editing is allowed.
pub struct ReadOnlyBanner {
    store: &'static SyncStatusStore,
    subscription: u64,
    shown: Option<Shown>,
    project: ProjectRoot,
    forget: Forget,
    /// Tells of files the host's version replaced.
    _notices: Entity<OverruledNotices>,
    _watch: Task<()>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Shown {
    message: &'static str,
    /// Locked with no session: the only case with a way out from here.
    offline: bool,
}

fn state(store: &SyncStatusStore) -> Option<Shown> {
    if store.may_edit() {
        return None;
    }
    let message = match store.progress().phase {
        SessionPhase::Idle | SessionPhase::Disconnected | SessionPhase::Failed => {
            "This multi-user project is not connected to its host."
        }
        _ if store.is_view_only() => "The host lets you look at this project, but not change it.",
        _ => "You can edit once your files are synced with the session.",
    };
    Some(Shown {
        message,
        offline: store.is_offline(),
    })
}

impl ReadOnlyBanner {
    /// The editor's banner; `project` gives the folder that is open.
    pub fn new(
        project: impl Fn() -> Option<PathBuf> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::watching(
            engine_fs::sync_status::store(),
            project,
            |root| engine_fs::sync::forget_participation(root).map_err(|e| e.to_string()),
            |path, cx| cx.reveal_path(path),
            window,
            cx,
        )
    }

    pub fn watching(
        store: &'static SyncStatusStore,
        project: impl Fn() -> Option<PathBuf> + 'static,
        forget: impl Fn(&Path) -> Result<(), String> + 'static,
        reveal: impl Fn(&Path, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The store calls this on the thread making the change.
        let (changes, changed) = smol::channel::bounded(1);
        let subscription = store.subscribe(move || {
            let _ = changes.try_send(());
        });
        let watch = cx.spawn(async move |this, cx| {
            while changed.recv().await.is_ok() {
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        let project: ProjectRoot = Rc::new(project);
        let reveal: Reveal = Rc::new(reveal);
        let notices =
            cx.new(|cx| OverruledNotices::new(store, project.clone(), reveal, window, cx));
        Self {
            store,
            subscription,
            shown: state(store),
            project,
            _notices: notices,
            forget: Rc::new(forget),
            _watch: watch,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let now = state(self.store);
        if now != self.shown {
            self.shown = now;
            cx.notify();
        }
    }

    pub fn message(&self) -> Option<&'static str> {
        self.shown.map(|shown| shown.message)
    }

    /// Ask before giving up the link to the host.
    fn confirm_edit_alone(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = (self.project)() else {
            return;
        };
        let forget = self.forget.clone();
        let this = cx.weak_entity();
        window.open_modal(cx, move |modal, _, cx| {
            let muted = cx.theme().muted_foreground;
            let danger = kit::tones(cx).danger;
            let (forget, root, this) = (forget.clone(), root.clone(), this.clone());
            let point = |icon: IconName, text: &'static str| {
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(icon).small().text_color(muted))
                    .child(div().flex_1().min_w_0().text_sm().child(text))
            };
            modal
                .confirm()
                .width(px(460.0))
                .title(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Icon::new(IconName::TriangleAlert).text_color(danger))
                        .child("Edit without the host?"),
                )
                .child(
                    v_flex()
                        .gap_3()
                        .child(div().text_sm().child(
                            "This turns your copy into an ordinary project that you edit on \
                             your own.",
                        ))
                        .child(point(
                            IconName::EditPencil,
                            "Your files stay as they are now",
                        ))
                        .child(point(
                            IconName::Replace,
                            "Joining the host again can overwrite what you change, \
                             depending on your sync mode",
                        )),
                )
                .button_props(
                    ModalButtonProps::default()
                        .ok_text("Edit on my own")
                        .ok_variant(ButtonVariant::Danger),
                )
                .on_ok(move |_, window, cx| {
                    if let Err(error) = forget(&root) {
                        tracing::error!("Leaving the multi-user project: {error}");
                        window.push_notification(
                            format!("Could not unlock the project: {error}"),
                            cx,
                        );
                    }
                    let _ = this.update(cx, |this, cx| this.refresh(cx));
                    true
                })
        });
    }
}

impl Drop for ReadOnlyBanner {
    fn drop(&mut self) {
        self.store.unsubscribe(self.subscription);
    }
}

impl Render for ReadOnlyBanner {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &kit::tones(cx);
        let warning = theme.warning;
        div()
            .w_full()
            .flex_none()
            .when_some(self.shown, |e, shown| {
                e.child(
                    chrome::banner(warning)
                        .debug_selector(|| "read-only-banner".to_owned())
                        .child(Icon::new(IconName::Lock).small().text_color(warning))
                        .child(
                            div()
                                .flex_none()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(warning)
                                .child("Read-only"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .truncate()
                                .child(shown.message),
                        )
                        .when(shown.offline, |e| {
                            e.child(
                                div()
                                    .flex_none()
                                    .debug_selector(|| "banner-edit-alone".to_owned())
                                    .child(
                                        Button::new("banner-edit-alone")
                                            .label("Edit without the host\u{2026}")
                                            .small()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.confirm_edit_alone(window, cx)
                                            })),
                                    ),
                            )
                        }),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    use gpui::{
        point, px, size, AppContext as _, Bounds, Context, Entity, IntoElement, Modifiers,
        ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window,
        WindowBounds, WindowOptions,
    };
    use ui::{v_flex, ContextModal as _};

    use super::{state, ReadOnlyBanner, SessionPhase, SyncStatusStore};
    use engine_fs::sync_status::SyncNotice;

    #[test]
    fn says_why_the_project_is_read_only() {
        let store = SyncStatusStore::default();
        assert_eq!(state(&store), None);
        store.lock_offline(Path::new("/p"));
        let shown = state(&store).unwrap();
        assert!(shown.message.contains("not connected") && shown.offline);
        store.begin(Path::new("/p"));
        store.update_progress(|p| p.phase = SessionPhase::Connecting);
        let shown = state(&store).unwrap();
        assert!(shown.message.contains("synced") && !shown.offline);
        store.set_ready(true);
        assert_eq!(state(&store), None);
        store.set_view_only(true);
        let shown = state(&store).unwrap();
        assert!(shown.message.contains("not change it") && !shown.offline);
        store.set_view_only(false);
        assert_eq!(state(&store), None);
    }

    /// The banner as the editor hosts it: at the top, with the modal layer.
    struct Host(Entity<ReadOnlyBanner>);

    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .size_full()
                .child(self.0.clone())
                .children(ui::Root::render_modal_layer(window, cx))
                .children(ui::Root::render_notification_layer(window, cx))
        }
    }

    fn open(
        cx: &mut TestAppContext,
        store: &'static SyncStatusStore,
        forgotten: Rc<Cell<bool>>,
        revealed: Rc<RefCell<Vec<PathBuf>>>,
        width: f32,
    ) -> gpui::AnyWindowHandle {
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(width), px(460.)),
                ))),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                let banner = cx.new(|cx| {
                    ReadOnlyBanner::watching(
                        store,
                        || Some(PathBuf::from("/p")),
                        move |_| {
                            forgotten.set(true);
                            store.end();
                            Ok(())
                        },
                        move |path: &Path, _: &mut gpui::App| {
                            revealed.borrow_mut().push(path.to_owned())
                        },
                        window,
                        cx,
                    )
                });
                let host = cx.new(|_| Host(banner));
                cx.new(|cx| ui::Root::new(host.into(), window, cx))
            })
            .expect("window")
        })
        .into()
    }

    fn offline_store() -> &'static SyncStatusStore {
        let store: &'static SyncStatusStore = Box::leak(Box::default());
        store.lock_offline(Path::new("/p"));
        store
    }

    #[gpui::test]
    fn leaving_the_project_is_confirmed_first(cx: &mut TestAppContext) {
        let forgotten = Rc::new(Cell::new(false));
        let handle = open(
            cx,
            offline_store(),
            forgotten.clone(),
            Default::default(),
            900.,
        );
        let mut cx = VisualTestContext::from_window(handle, cx);
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
        };
        draw(&mut cx);
        let button = cx.debug_bounds("banner-edit-alone").expect("the way out");
        cx.simulate_click(button.center(), Modifiers::none());
        draw(&mut cx);
        assert!(cx.update(|window, cx| window.has_active_modal(cx)));
        assert!(!forgotten.get(), "nothing before the confirmation");

        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        assert!(!forgotten.get(), "cancelled");
    }

    fn overrule(store: &SyncStatusStore, path: &str) {
        store.notify(SyncNotice::Overruled { path: path.into() });
    }

    #[gpui::test]
    fn an_overruled_file_is_told_of_with_its_kept_copy(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let store = offline_store();
        let revealed = Rc::new(RefCell::new(Vec::new()));
        // Raised before anyone listens: still told.
        overrule(store, "assets/level.level");
        let handle = open(cx, store, Default::default(), revealed.clone(), 900.);
        let mut cx = VisualTestContext::from_window(handle, cx);
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
        };
        let shown =
            |cx: &mut VisualTestContext| cx.update(|window, cx| window.notifications(cx).len());
        draw(&mut cx);
        assert_eq!(shown(&mut cx), 1);
        assert!(store.take_notices().is_empty(), "consumed");

        overrule(store, "src/game.rs");
        draw(&mut cx);
        assert_eq!(shown(&mut cx), 2);

        // Many at once are one.
        for i in 0..50 {
            overrule(store, &format!("assets/{i}.bin"));
        }
        draw(&mut cx);
        assert_eq!(shown(&mut cx), 3);
        assert!(revealed.borrow().is_empty());
    }

    #[test]
    fn banner_screenshots() {
        let Some(out) = std::env::var_os("PULSAR_SYNC_SHOTS").map(PathBuf::from) else {
            return;
        };
        let mut cx = TestAppContext::with_real_text_system().with_assets(ui::assets::Assets);
        for width in [1100., 620.] {
            let handle = open(
                &mut cx,
                offline_store(),
                Default::default(),
                Default::default(),
                width,
            );
            let headless =
                gpui::headless::HeadlessWindow::attach(handle, &mut cx).expect("a GPU adapter");
            let save = |cx: &mut TestAppContext, name: &str| {
                for _ in 0..6 {
                    headless.draw(cx, true);
                    // Modals animate in.
                    std::thread::sleep(std::time::Duration::from_millis(80));
                }
                let _ = headless.settle(cx);
                let (w, h) = headless.size();
                std::fs::create_dir_all(&out).unwrap();
                image::RgbaImage::from_raw(w, h, headless.presented())
                    .expect("frame size")
                    .save(out.join(format!("{name}-{}.png", width as u32)))
                    .unwrap();
            };
            save(&mut cx, "banner");
            let mut visual = VisualTestContext::from_window(handle, &cx);
            let button = visual
                .debug_bounds("banner-edit-alone")
                .expect("the way out");
            visual.simulate_click(button.center(), Modifiers::none());
            save(&mut cx, "banner-confirm");
        }
        for width in [1100., 620.] {
            let store = offline_store();
            overrule(
                store,
                "assets/environment/biomes/temperate_forest/trees/beech_bark_4k.png",
            );
            overrule(store, "src/game.rs");
            let handle = open(
                &mut cx,
                store,
                Default::default(),
                Default::default(),
                width,
            );
            let headless =
                gpui::headless::HeadlessWindow::attach(handle, &mut cx).expect("a GPU adapter");
            for _ in 0..8 {
                headless.draw(&mut cx, true);
                cx.run_until_parked();
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
            let _ = headless.settle(&mut cx);
            let (w, h) = headless.size();
            image::RgbaImage::from_raw(w, h, headless.presented())
                .expect("frame size")
                .save(out.join(format!("notice-overruled-{}.png", width as u32)))
                .unwrap();
        }
    }
}
