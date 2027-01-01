// One object in each level has this class. It drives the HUD.
export default class Rules extends ScriptClass {
    @ownComponent hud!: WidgetComponent;

    // Set for each level.
    place: string = "";

    begin_play(): void {
        this.hud.set_text("Message", this.place);
    }

    @on("MatchEnded", "global")
    async ended(won: boolean): Promise<void> {
        this.hud.set_text("Message", "You walked the whole road!");
        await wait(4.0);
        // A level that was left is as the player left it, until it is forgotten.
        save.forget_levels();
        game.load_level("scene/valley.level");
    }
}
