// The rules of Outpost: light the three beacons. F1 flies over the outpost as a
// spectator, and F1 again goes back to the character.
export default class Rules extends ScriptClass {
    @ownComponent hud!: WidgetComponent;

    needed: int = 3;
    lit: int = 0;
    spectating: boolean = false;

    begin_play(): void {
        this.show_count();
        this.hud.set_text("Lives", "");
        this.hud.set_text("Message", "Light the three beacons. F1 looks around.");
    }

    @on("ScoreChanged", "global")
    scored(who: Entity, score: int, delta: int): void {
        this.lit += delta;
        this.show_count();
        if (this.lit == this.needed) {
            game.end_match(true);
        }
    }

    // F1 is key 159.
    @on("KeyDown", "global")
    key_down(key: int): void {
        if (key == 159) {
            this.spectating = !this.spectating;
            game.set_spectating(this.spectating);
        }
    }

    @on("MatchEnded", "global")
    ended(won: boolean): void {
        this.hud.set_text("Message", "All beacons are lit.");
    }

    show_count(): void {
        this.hud.set_text("Coins", "Beacons " + (this.lit as string) + " / " + (this.needed as string));
    }
}
