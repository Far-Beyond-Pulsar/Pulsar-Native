// One object in the level has this class. It drives the HUD.
//
// Using a switch needs nothing here: the engine's default character has an
// InteractorComponent, shows the prompt and uses what it faces when E is pressed.
export default class Rules extends ScriptClass {
    @ownComponent hud!: WidgetComponent;

    needed: int = 3;
    thrown: int = 0;

    begin_play(): void {
        this.show_count();
        this.hud.set_text("Message", "Throw the three switches to open the door.");
    }

    @on("Interacted", "global")
    used(what: Entity, by: Entity): void {
        this.thrown += 1;
        this.show_count();
        if (this.thrown >= this.needed) {
            this.hud.set_text("Message", "The door is open. Walk out.");
        }
    }

    @on("MatchEnded", "global")
    async ended(won: boolean): Promise<void> {
        this.hud.set_text("Message", "You are out!");
        await wait(4.0);
        game.restart_level();
    }

    show_count(): void {
        this.hud.set_text("Counter", "Switches " + (this.thrown as string) + " / " + (this.needed as string));
    }
}
