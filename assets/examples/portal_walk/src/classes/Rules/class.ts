// One object in the level has this class. It drives the HUD.
export default class Rules extends ScriptClass {
    @ownComponent hud!: WidgetComponent;

    begin_play(): void {
        this.hud.set_text("Message", "Walk through the doorway.");
    }

    @on("MatchEnded", "global")
    async ended(won: boolean): Promise<void> {
        this.hud.set_text("Message", "You are through!");
        await wait(4.0);
        game.restart_level();
    }
}
