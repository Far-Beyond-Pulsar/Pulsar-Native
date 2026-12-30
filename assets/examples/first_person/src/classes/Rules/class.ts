// One object in the level has this class. It drives the HUD, hears the E key
// (its PlayerInputComponent names `input/Interact.inputmap`) and uses what the
// player's character is aimed at.
export default class Rules extends ScriptClass {
    @ownComponent hud!: WidgetComponent;

    needed: int = 3;
    thrown: int = 0;

    begin_play(): void {
        this.show_count();
        this.hud.set_text("Message", "Throw the three switches to open the door.");
    }

    @on("input::IA_Interact.triggered", "self")
    interact(me: Entity, value: number, x: number, y: number, z: number, elapsed: number, triggered_for: number): void {
        let player: Entity = game.player();
        if (InteractorComponent.of(player).exists) {
            InteractorComponent.of(player).interact();
        }
    }

    @on("InteractionFocusChanged", "global")
    focus(who: Entity, target: Entity, prompt: string): void {
        if (prompt == "") {
            this.hud.set_text("Prompt", "");
        } else {
            this.hud.set_text("Prompt", "E: " + prompt);
        }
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
