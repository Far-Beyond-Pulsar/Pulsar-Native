use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    div, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window,
};
use ui::dock::{Panel, PanelEvent, PanelView, SaveTab};
use ui::{ContextModal as _, Root};
use ui_common::close_hooks::SaveWindow;

use super::{ask, Unsaved};

/// A tab with unsaved changes whose save ends as `ends` says.
struct Tab {
    ends: Result<(), String>,
    saves: usize,
    focus: FocusHandle,
}

impl EventEmitter<PanelEvent> for Tab {}

impl Focusable for Tab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for Tab {
    fn panel_name(&self) -> &'static str {
        "tab"
    }
    fn can_save_tab(&self, _: &App) -> bool {
        true
    }
    fn save_tab(&mut self, _: &mut Window, cx: &mut App) -> SaveTab {
        self.saves += 1;
        let ends = self.ends.clone();
        cx.background_executor().spawn(async move { ends })
    }
}

impl Render for Tab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

struct Host;

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .children(Root::render_modal_layer(window, cx))
    }
}

#[derive(Clone, Default)]
struct Answers {
    discarded: Rc<Cell<usize>>,
    saved: Rc<Cell<usize>>,
}

fn open(cx: &mut TestAppContext) -> &mut VisualTestContext {
    cx.update(ui::init);
    let (_, cx) = cx.add_window_view(|window, cx| {
        let host = cx.new(|_| Host);
        Root::new(host.into(), window, cx)
    });
    cx
}

/// Ask about one tab for each of `ends`.
fn asked(cx: &mut VisualTestContext, ends: &[Result<(), String>]) -> (Vec<Entity<Tab>>, Answers) {
    let answers = Answers::default();
    let tabs: Vec<Entity<Tab>> = ends
        .iter()
        .map(|ends| {
            cx.new(|cx| Tab {
                ends: ends.clone(),
                saves: 0,
                focus: cx.focus_handle(),
            })
        })
        .collect();
    let (discard, saved) = (answers.discarded.clone(), answers.saved.clone());
    cx.update(|window, cx| {
        let unsaved = tabs
            .iter()
            .map(|tab| {
                let panel: Arc<dyn PanelView> = Arc::new(tab.clone());
                let save: SaveWindow = Rc::new(move |window, cx| panel.save_tab(window, cx));
                Unsaved {
                    name: "tab".into(),
                    save: Some((window.window_handle(), save)),
                }
            })
            .collect();
        ask(
            unsaved,
            window,
            cx,
            move |_, _| discard.set(discard.get() + 1),
            move |_, _| saved.set(saved.get() + 1),
        );
    });
    draw(cx);
    (tabs, answers)
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
    }
}

fn saves(cx: &mut VisualTestContext, tabs: &[Entity<Tab>]) -> Vec<usize> {
    tabs.iter()
        .map(|tab| tab.read_with(cx, |tab, _| tab.saves))
        .collect()
}

fn asking(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| window.has_active_modal(cx))
}

#[gpui::test]
fn save_writes_every_tab_and_then_goes_on(cx: &mut TestAppContext) {
    let cx = open(cx);
    let (tabs, answers) = asked(cx, &[Ok(()), Ok(())]);
    assert!(asking(cx));
    assert_eq!(saves(cx, &tabs), [0, 0], "nothing is written unasked");
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert_eq!(saves(cx, &tabs), [1, 1]);
    assert_eq!((answers.saved.get(), answers.discarded.get()), (1, 0));
    assert!(!asking(cx));
}

#[gpui::test]
fn a_failed_save_does_not_go_on(cx: &mut TestAppContext) {
    let cx = open(cx);
    let (tabs, answers) = asked(cx, &[Err("disk full".into()), Ok(())]);
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert_eq!(saves(cx, &tabs), [1, 1], "the others are still saved");
    assert_eq!((answers.saved.get(), answers.discarded.get()), (0, 0));
    let told = cx.update(|window, cx| window.notifications(cx).len());
    assert_eq!(told, 1, "the person hears which save failed");
    cx.update(|window, cx| window.clear_notifications(cx));
    cx.executor().advance_clock(Duration::from_secs(10));
    draw(cx);
}

#[gpui::test]
fn cancel_writes_nothing_and_stays(cx: &mut TestAppContext) {
    let cx = open(cx);
    let (tabs, answers) = asked(cx, &[Ok(())]);
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(!asking(cx));
    assert_eq!(saves(cx, &tabs), [0]);
    assert_eq!((answers.saved.get(), answers.discarded.get()), (0, 0));
}
