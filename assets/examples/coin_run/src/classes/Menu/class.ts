// The title menu and the options menu of Coin Run, drawn by `ui/Menu.widget`.
// A round starts with the menu up: the input mode is `UI`, so the controls move
// between the buttons (mouse, keyboard or gamepad) and not the character.
//
// Each option button changes one thing and shows the new value in its text.
// Leaving the options saves them for the next start.
export default class Menu extends ScriptClass {
    @ownComponent menu!: WidgetComponent;

    in_options: boolean = false;
    // 0: borderless, 1: a 1280x720 window, 2: a 1920x1080 window.
    window_choice: int = 0;
    frame_rate: int = 0;

    begin_play(): void {
        this.show_title();
    }

    show_title(): void {
        this.in_options = false;
        game.set_input_mode("UI");
        this.menu.set_choice("Options", "collapsed");
        this.menu.set_choice("Main", "visible");
        this.menu.set_focus("PlayButton");
    }

    show_options(): void {
        this.in_options = true;
        this.menu.set_choice("Main", "collapsed");
        this.menu.set_choice("Options", "visible");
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
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-2-3-5.clicked")
    play(): void {
        this.menu.set_choice("Main", "collapsed");
        this.menu.set_choice("Options", "collapsed");
        this.menu.clear_focus();
        game.set_input_mode("Game");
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

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-11-12-24.clicked")
    reset(): void {
        graphics.reset();
        this.show_options();
    }

    @onComponent("menu", "widget::c0111a00-0000-4000-8000-0000000000f1.1-11-12-26.clicked")
    back(): void {
        graphics.save();
        this.show_title();
    }

    // Escape, or the right face button of a gamepad.
    @onComponent("menu", "WidgetComponent.on_back")
    pressed_back(): void {
        if (this.in_options) {
            this.back();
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
