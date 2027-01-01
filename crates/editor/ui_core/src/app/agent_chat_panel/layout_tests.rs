use super::AgentChatPanel;
use super::DisplayItem;
use gpui::{
    point, px, size, AppContext as _, Bounds, Modifiers, TestAppContext, VisualTestContext,
    WindowBounds, WindowOptions,
};
use ui::dock::{DockArea, TabPanel};

#[gpui::test]
fn native_chat_layout_keeps_the_stack_above_the_composer(cx: &mut TestAppContext) {
    const LONG_SUGGESTION: &str =
        "Summarize my Cargo.toml dependencies and explain what each dependency contributes to startup, then highlight which ones are optional.";
    let _globals = crate::app::engine_globals();
    engine_state::EngineContext::new().set_global();
    cx.update(ui::init);
    for width in [380., 1100.] {
        let mut panel = None;
        let window = cx.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(width), px(760.)),
                    ))),
                    ..Default::default()
                },
                |window, cx| {
                    let dock = cx.new(|cx| DockArea::new("chat-layout-test", None, window, cx));
                    let tabs = cx.new(|cx| {
                        TabPanel::new(None, dock.downgrade(), Default::default(), window, cx)
                    });
                    let chat = cx.new(|cx| AgentChatPanel::new(dock, tabs, window, cx));
                    panel = Some(chat.clone());
                    cx.new(|cx| ui::Root::new(chat.into(), window, cx))
                },
            )
            .expect("chat window")
        });
        let panel = panel.expect("chat panel");
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        panel.update(&mut visual, |chat, cx| {
            chat.display_items = vec![
                DisplayItem::UserMessage {
                    content: "Review the forest level.".into(),
                    message_index: 1,
                },
                DisplayItem::AssistantMessage {
                    content: "The path reads clearly from the spawn camera.".into(),
                    message_index: 2,
                    is_streaming: false,
                },
            ];
            chat.next_steps.restore(
                &chat.current_chat_id,
                vec![
                    LONG_SUGGESTION.into(),
                    "Inspect the camera framing.".into(),
                    "Write a scene checklist.".into(),
                ],
            );
            cx.notify();
        });
        for _ in 0..3 {
            panel.update(&mut visual, |_, cx| cx.notify());
            visual.update(|window, cx| window.draw(cx).clear());
            visual.run_until_parked();
        }
        panel.read_with(&visual, |chat, _| {
            eprintln!(
                "DIAG width={width} chat={:?} root={:?} project={:?} cards={} panel_width={:?}",
                chat.current_chat_id,
                chat.loaded_chat_project_root,
                engine_state::get_project_path(),
                chat.next_steps.cards(&chat.current_chat_id).len(),
                chat.panel_width,
            );
        });
        let toolbar = visual.debug_bounds("agent-chat-toolbar").expect("toolbar");
        assert_eq!(toolbar.size.height, px(34.5));
        let composer = visual
            .debug_bounds("agent-chat-composer")
            .expect("composer");
        let stack = visual
            .debug_bounds("agent-chat-next-stack")
            .expect("suggestion stack");
        let text = visual
            .debug_bounds("agent-next-wrapped-text")
            .expect("wrapped text");
        assert!(text.left() >= stack.left() && text.right() <= stack.right());
        assert!(stack.top() >= toolbar.bottom());
        assert!(stack.bottom() < composer.top());
        let avatar = visual
            .debug_bounds("agent-chat-user-avatar")
            .expect("user avatar");
        assert_eq!(avatar.size, size(px(32.), px(32.)));
        assert_eq!(toolbar.right() - stack.right(), px(16.));
        assert_eq!(
            visual
                .debug_bounds("agent-chat-history")
                .map(|bounds| bounds.size.width),
            (width > 692.).then_some(px(238.))
        );
        visual.simulate_click(
            point(stack.center().x, stack.top() + px(18.)),
            Modifiers::none(),
        );
        assert_eq!(
            panel.read_with(&visual, |chat, cx| chat
                .prompt_input
                .read(cx)
                .text()
                .to_string()),
            LONG_SUGGESTION
        );
        visual.simulate_keystrokes("shift-enter");
        assert!(panel
            .read_with(&visual, |chat, cx| chat
                .prompt_input
                .read(cx)
                .text()
                .to_string())
            .contains('\n'));
    }
}

/// #2342: the "AI settings" button runs inside the panel's own update. Opening
/// the Editor Settings window draws it synchronously (wgpui's `App::open_window`
/// renders once before returning), and the AI page reads this panel back, so a
/// direct open panicked with "cannot read AgentChatPanel while it is already
/// being updated". The open must be deferred until after the update ends.
#[gpui::test]
fn ai_settings_opens_while_the_panel_is_being_updated(cx: &mut TestAppContext) {
    let _globals = crate::app::engine_globals();
    engine_state::EngineContext::new().set_global();
    cx.update(|cx| {
        // As the engine binary does at startup, before any init.
        cx.set_global(window_manager::WindowManager::new());
        cx.set_global(window_manager::WindowRegistry::new());
        ui::init(cx);
        // The AI page builds its connections view through this factory; without
        // it the settings window renders no `ai-connections` at all.
        ui_settings::register_ai_connections(super::build_ai_connections, cx);
    });
    let mut panel = None;
    let window = cx.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(1100.), px(760.)),
                ))),
                ..Default::default()
            },
            |window, cx| {
                let dock = cx.new(|cx| DockArea::new("chat-settings-test", None, window, cx));
                let tabs = cx.new(|cx| {
                    TabPanel::new(None, dock.downgrade(), Default::default(), window, cx)
                });
                let chat = cx.new(|cx| AgentChatPanel::new(dock, tabs, window, cx));
                panel = Some(chat.clone());
                cx.new(|cx| ui::Root::new(chat.into(), window, cx))
            },
        )
        .expect("chat window")
    });
    let panel = panel.expect("chat panel");
    let chat_handle: gpui::AnyWindowHandle = window.into();
    let mut visual = VisualTestContext::from_window(chat_handle, cx);
    visual.run_until_parked();

    // The click path: `show_settings` runs while the panel is under its own
    // mutable lease (the button's listener).
    panel.update(&mut visual, |_, cx| {
        super::configuration::show_settings(panel.clone(), cx);
    });
    visual.run_until_parked();

    // The deferred open ran: the Editor Settings window exists next to the chat.
    let settings = cx
        .read(|cx| {
            cx.windows()
                .into_iter()
                .find(|handle| *handle != chat_handle)
        })
        .expect("settings window");

    // It opened on the AI page: the connections view rendered and read the panel.
    let mut settings_visual = VisualTestContext::from_window(settings, cx);
    for _ in 0..3 {
        settings_visual.update(|window, cx| window.draw(cx).clear());
        settings_visual.run_until_parked();
    }
    assert!(settings_visual.debug_bounds("ai-connections").is_some());
}
