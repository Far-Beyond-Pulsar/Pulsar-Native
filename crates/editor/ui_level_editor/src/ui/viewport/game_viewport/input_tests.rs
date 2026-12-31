//! What a player holds down is let go when its release cannot reach the game.

use std::sync::Arc;

use gpui::{
    div, px, AppContext as _, Capslock, Context, Entity, IntoElement, KeyDownEvent, Keystroke,
    ModifierSides, Modifiers, ModifiersChangedEvent, MouseButton, ParentElement as _, Pixels,
    Point, Render, Styled as _, TestAppContext, VisualTestContext, Window,
};
use pulsar_pie_abi::input_kind;

use super::GameViewport;
use crate::state::LevelEditorState;

/// The game panel on the left, another panel beside it.
struct Beside {
    game: Entity<GameViewport>,
}

impl Render for Beside {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .child(div().w(px(200.)).h_full().child(self.game.clone()))
            .child(div().w(px(200.)).h_full())
    }
}

const IN_THE_GAME: Point<Pixels> = Point {
    x: px(100.),
    y: px(100.),
};
const BESIDE_IT: Point<Pixels> = Point {
    x: px(300.),
    y: px(100.),
};

fn open(cx: &mut TestAppContext) -> (Entity<GameViewport>, &mut VisualTestContext) {
    cx.update(ui::init);
    let state = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
    let (root, cx) = cx.add_window_view(move |_, cx| Beside {
        game: cx.new(|cx| GameViewport::new(state, cx)),
    });
    let game = root.read_with(cx, |root, _| root.game.clone());
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (game, cx)
}

/// The kinds and codes the game was told are down.
fn held(game: &Entity<GameViewport>, cx: &VisualTestContext) -> Vec<(u32, u32)> {
    game.read_with(cx, |game, _| {
        game.held
            .iter()
            .map(|held| (held.kind, held.button_or_key))
            .collect()
    })
}

#[gpui::test]
fn a_button_let_go_outside_the_panel_is_let_go_in_the_game(cx: &mut TestAppContext) {
    let (game, cx) = open(cx);
    cx.simulate_mouse_down(IN_THE_GAME, MouseButton::Right, Modifiers::default());
    assert_eq!(held(&game, cx), [(input_kind::MOUSE_BUTTON, 1)]);
    cx.simulate_mouse_move(BESIDE_IT, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(BESIDE_IT, MouseButton::Right, Modifiers::default());
    assert_eq!(held(&game, cx), []);
    // The player is still in the game.
    assert!(game.read_with(cx, |game, _| game.captured));
}

#[gpui::test]
fn another_program_in_front_lets_go_of_what_is_held(cx: &mut TestAppContext) {
    let (game, cx) = open(cx);
    cx.simulate_mouse_down(IN_THE_GAME, MouseButton::Left, Modifiers::default());
    cx.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse("w").unwrap(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_modifiers_change(Modifiers::alt());
    assert_eq!(held(&game, cx).len(), 3);
    cx.deactivate_window();
    cx.run_until_parked();
    assert_eq!(held(&game, cx), []);
    // Coming back, the keys still go to the game.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert!(game.read_with(cx, |game, _| game.captured));
}

#[gpui::test]
fn a_right_hand_modifier_reaches_the_game_as_the_right_key(cx: &mut TestAppContext) {
    let (game, cx) = open(cx);
    cx.simulate_mouse_down(IN_THE_GAME, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(IN_THE_GAME, MouseButton::Left, Modifiers::default());
    let changed = |modifiers, sides| ModifiersChangedEvent {
        modifiers,
        capslock: Capslock::default(),
        sides: Some(sides),
    };
    // Shift is reported down before its side is known: nothing is guessed.
    cx.simulate_event(changed(Modifiers::shift(), ModifierSides::default()));
    assert_eq!(held(&game, cx), []);
    let right = ModifierSides {
        left: Modifiers::default(),
        right: Modifiers::shift(),
    };
    cx.simulate_event(changed(Modifiers::shift(), right));
    assert_eq!(held(&game, cx), [(input_kind::KEY, 61)]);
    // The left one as well, and then only the right one comes up.
    let both = ModifierSides {
        left: Modifiers::shift(),
        right: Modifiers::shift(),
    };
    cx.simulate_event(changed(Modifiers::shift(), both));
    assert_eq!(
        held(&game, cx),
        [(input_kind::KEY, 61), (input_kind::KEY, 60)]
    );
    let left = ModifierSides {
        left: Modifiers::shift(),
        right: Modifiers::default(),
    };
    cx.simulate_event(changed(Modifiers::shift(), left));
    assert_eq!(held(&game, cx), [(input_kind::KEY, 60)]);
}
