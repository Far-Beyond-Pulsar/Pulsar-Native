// The menus of Coin Run, drawn by `ui/Menu.widget`: the title, the pause menu,
// the options, the save slots and the question before a save is replaced. A round starts with the title up, with the
// input mode `UI`, so the controls move between the buttons (mouse, keyboard or
// gamepad) and not the character.
//
// Escape, P or the Start button of a gamepad pauses the game. A paused game
// still runs its menus, but no game time passes, so `wait` does not end while
// the pause menu is up.
//
// Each option button changes one thing and shows the new value in its text.
// Leaving the options saves them for the next start.
export default class Menu extends ScriptClass {
    @ownComponent menu!: WidgetComponent;

    // What shows: "title", "pause", "options", "save", "load", "replace" or "game".
    screen: string = "title";
    // The slot the player is asked about before its save is replaced.
    asked_slot: string = "";
    paused: boolean = false;
    // 0: borderless, 1: a 1280x720 window, 2: a 1920x1080 window.
    window_choice: int = 0;
    frame_rate: int = 0;
    // 0: slow, 1: normal, 2: fast.
    look_speed: int = 1;
    invert_look: boolean = false;

    begin_play(): void {
        // The look settings are files of the game, so they outlast a restart.
        if (std.file_exists("look_slow")) {
            this.look_speed = 0;
        } else if (std.file_exists("look_fast")) {
            this.look_speed = 2;
        }
        this.invert_look = std.file_exists("look_inverted");
        this.show_title();
    }

    // A respawned character starts with the default look, so it is set again.
    tick(delta: number): void {
        this.apply_look();
    }

    // Show one panel, or none while the game is played.
    show(screen: string): void {
        this.screen = screen;
        this.menu.set_choice("Main", screen == "title" ? "visible" : "collapsed");
        this.menu.set_choice("Pause", screen == "pause" ? "visible" : "collapsed");
        this.menu.set_choice("Options", screen == "options" ? "visible" : "collapsed");
        this.menu.set_choice("Slots", screen == "save" || screen == "load" ? "visible" : "collapsed");
        this.menu.set_choice("Confirm", screen == "replace" ? "visible" : "collapsed");
    }

    show_title(): void {
        this.paused = false;
        game.set_input_mode("UI");
        this.show("title");
        this.menu.set_focus("PlayButton");
    }

    show_pause(): void {
        this.show("pause");
        this.menu.set_focus("ResumeButton");
    }

    show_options(): void {
        this.show("options");
        this.menu.set_focus("WindowButton");

        if (graphics.window_mode() == "Windowed") {
            this.window_choice = 1;
        }
        this.frame_rate = graphics.frame_rate_cap();
        this.show_window();
        this.show_vsync();
        this.show_frame_rate();
        this.show_upscaling();
        this.show_bloom();
        this.show_look();
    }

    // The save slots, to write one or to read one.
    show_slots(screen: string): void {
        this.show(screen);
        this.menu.set_text("SlotsTitle", screen == "save" ? "Save game" : "Load game");
        this.menu.set_text("Slot1", "Slot 1: " + this.describe("slot1"));
        this.menu.set_text("Slot2", "Slot 2: " + this.describe("slot2"));
        this.menu.set_text("Slot3", "Slot 3: " + this.describe("slot3"));
        this.menu.set_focus("Slot1Button");
    }

    // What a slot holds: when it was saved and how long the game had been played.
    describe(slot: string): string {
        if (!save.exists(slot)) {
            return "empty";
        }
        let minutes: int = (save.play_time_of(slot) / 60.0) as int;
        return std.format_human(save.time_of(slot)) + ", " + (minutes as string) + " min played";
    }

    start(): void {
        this.apply_look();
        this.paused = false;
        this.show("game");
        this.menu.clear_focus();
        game.set_paused(false);
        game.set_input_mode("Game");
    }

    pause(): void {
        this.paused = true;
        game.set_paused(true);
        game.set_input_mode("UI");
        this.menu.set_text("PauseStatus", "");
        this.show_pause();
    }

    // Back to the menu the options or the slots were opened from.
    leave_submenu(): void {
        if (this.paused) {
            this.show_pause();
        } else {
            this.show_title();
        }
    }

    // Escape is key 114 and P is key 34.
    @on("KeyDown", "global")
    key_down(key: int): void {
        if (this.screen == "game" && (key == 114 || key == 34)) {
            this.pause();
        } else if (this.screen == "pause" && key == 34) {
            this.start();
        }
    }

    @on("ControllerChanged", "global")
    pad_changed(control: string, value: number): void {
        if (control != "Gamepad.Start" || value < 0.5) {
            return;
        }
        if (this.screen == "game") {
            this.pause();
        } else if (this.screen == "pause") {
            this.start();
        }
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-2-3-5.clicked")
    play(): void {
        this.start();
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-2-3-53.clicked")
    load_from_title(): void {
        this.show_slots("load");
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-28-29-31.clicked")
    resume(): void {
        this.start();
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-28-29-33.clicked")
    save_game(): void {
        this.show_slots("save");
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-28-29-35.clicked")
    load_game(): void {
        this.show_slots("load");
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-28-29-37.clicked")
    pause_options(): void {
        this.show_options();
    }

    // The level starts again from its file, with the title up.
    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-28-29-39.clicked")
    main_menu(): void {
        game.restart_level();
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-42-43-45.clicked")
    slot_1(): void {
        this.use_slot("slot1");
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-42-43-47.clicked")
    slot_2(): void {
        this.use_slot("slot2");
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-42-43-49.clicked")
    slot_3(): void {
        this.use_slot("slot3");
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-42-43-51.clicked")
    slots_back(): void {
        this.leave_submenu();
    }

    use_slot(slot: string): void {
        if (this.screen == "load") {
            if (save.exists(slot)) {
                save.load(slot);
            }
        } else if (save.exists(slot)) {
            this.ask_to_replace(slot);
        } else {
            this.write(slot);
        }
    }

    // Saving over a save loses it, so the player says yes first. The button that
    // keeps it has the focus: pressing Enter twice does not lose anything.
    ask_to_replace(slot: string): void {
        this.asked_slot = slot;
        this.show("replace");
        let number: string = "1";
        if (slot == "slot2") {
            number = "2";
        } else if (slot == "slot3") {
            number = "3";
        }
        this.menu.set_text("ConfirmTitle", "Replace slot " + number + "?");
        this.menu.set_text("ConfirmDetail", "It holds " + this.describe(slot));
        this.menu.set_focus("KeepSaveButton");
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-55-56-59.clicked")
    replace_save(): void {
        this.write(this.asked_slot);
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-55-56-61.clicked")
    keep_save(): void {
        this.show_slots("save");
    }

    write(slot: string): void {
        this.show_pause();
        this.menu.set_text("PauseStatus", "Saving...");
        save.save(slot);
    }

    @on("GameSaved", "global")
    saved(slot: string, error: string): void {
        this.menu.set_text("PauseStatus", error == "" ? "Game saved." : "Not saved: " + error);
    }

    // A loaded game has the menu as it was saved: put it away.
    @on("GameLoaded", "global")
    loaded(slot: string, error: string): void {
        if (error == "") {
            this.start();
        }
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-2-3-7.clicked")
    options(): void {
        this.show_options();
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-2-3-9.clicked")
    quit(): void {
        game.quit();
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-11-12-14.clicked")
    next_window(): void {
        this.window_choice += 1;
        if (this.window_choice > 2) {
            this.window_choice = 0;
        }
        if (this.window_choice == 0) {
            graphics.set_window("Borderless", "", "");
        } else if (this.window_choice == 1) {
            graphics.set_window("Windowed", "1280x720", "");
        } else {
            graphics.set_window("Windowed", "1920x1080", "");
        }
        this.show_window();
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-11-12-16.clicked")
    toggle_vsync(): void {
        graphics.set_vsync(!graphics.vsync());
        this.show_vsync();
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-11-12-18.clicked")
    next_frame_rate(): void {
        if (this.frame_rate == 0) {
            this.frame_rate = 60;
        } else if (this.frame_rate == 60) {
            this.frame_rate = 120;
        } else if (this.frame_rate == 120) {
            this.frame_rate = 144;
        } else {
            this.frame_rate = 0;
        }
        game.set_frame_rate_cap(this.frame_rate);
        this.show_frame_rate();
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-11-12-20.clicked")
    next_upscaling(): void {
        let now: string = graphics.get_choice("rendering.tsr_quality");
        let next: string = "auto";
        if (now == "auto") {
            next = "quality";
        } else if (now == "quality") {
            next = "balanced";
        } else if (now == "balanced") {
            next = "performance";
        }
        graphics.set_choice("rendering.tsr_quality", next);
        this.show_upscaling();
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-11-12-22.clicked")
    toggle_bloom(): void {
        graphics.set_toggle("graphics.bloom_enabled", !graphics.get_toggle("graphics.bloom_enabled"));
        this.show_bloom();
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-11-12-63.clicked")
    next_look_speed(): void {
        std.file_delete("look_slow");
        std.file_delete("look_fast");
        this.look_speed += 1;
        if (this.look_speed > 2) {
            this.look_speed = 0;
            std.file_write("look_slow", "");
        } else if (this.look_speed == 2) {
            std.file_write("look_fast", "");
        }
        this.apply_look();
        this.show_look();
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-11-12-65.clicked")
    toggle_invert_look(): void {
        this.invert_look = !this.invert_look;
        if (this.invert_look) {
            std.file_write("look_inverted", "");
        } else {
            std.file_delete("look_inverted");
        }
        this.apply_look();
        this.show_look();
    }

    // Degrees the view turns for one unit of mouse or stick.
    apply_look(): void {
        let player: Entity = game.player();
        if (CharacterComponent.of(player).exists) {
            let degrees: number = 1.0;
            if (this.look_speed == 0) {
                degrees = 0.5;
            } else if (this.look_speed == 2) {
                degrees = 2.0;
            }
            CharacterComponent.of(player).set_look_speed(degrees, this.invert_look);
        }
    }

    show_look(): void {
        if (this.look_speed == 0) {
            this.menu.set_text("LookSpeed", "Look speed: Slow");
        } else if (this.look_speed == 2) {
            this.menu.set_text("LookSpeed", "Look speed: Fast");
        } else {
            this.menu.set_text("LookSpeed", "Look speed: Normal");
        }
        this.menu.set_text("InvertY", this.invert_look ? "Invert look: On" : "Invert look: Off");
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-11-12-24.clicked")
    reset(): void {
        graphics.reset();
        this.show_options();
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-11-12-26.clicked")
    back(): void {
        graphics.save();
        this.leave_submenu();
    }

    // Escape, or the right face button of a gamepad.
    @onComponent("menu", "WidgetComponent.on_back")
    pressed_back(): void {
        if (this.screen == "options") {
            this.back();
        } else if (this.screen == "save" || this.screen == "load") {
            this.leave_submenu();
        } else if (this.screen == "replace") {
            this.keep_save();
        } else if (this.screen == "pause") {
            this.start();
        }
    }

    show_window(): void {
        if (this.window_choice == 0) {
            this.menu.set_text("Window", "Window: Borderless");
        } else if (this.window_choice == 1) {
            this.menu.set_text("Window", "Window: 1280 x 720");
        } else {
            this.menu.set_text("Window", "Window: 1920 x 1080");
        }
    }

    show_vsync(): void {
        this.menu.set_text("VSync", graphics.vsync() ? "VSync: On" : "VSync: Off");
    }

    show_frame_rate(): void {
        if (this.frame_rate == 0) {
            this.menu.set_text("FrameRate", "Frame rate: No limit");
        } else {
            this.menu.set_text("FrameRate", "Frame rate: " + (this.frame_rate as string));
        }
    }

    show_upscaling(): void {
        this.menu.set_text("Upscaling", "Upscaling: " + graphics.get_choice("rendering.tsr_quality"));
    }

    show_bloom(): void {
        let on: boolean = graphics.get_toggle("graphics.bloom_enabled");
        this.menu.set_text("Bloom", on ? "Bloom: On" : "Bloom: Off");
    }
}
