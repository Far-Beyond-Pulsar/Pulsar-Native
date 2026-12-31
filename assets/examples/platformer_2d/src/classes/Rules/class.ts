// One object in the level has this class. It drives the HUD and starts the
// level again after a win.
export default class Rules extends ScriptClass {
    @ownComponent hud!: WidgetComponent;

    needed: int = 4;

    begin_play(): void {
        this.hud.set_text("Counter", "Gems 0 / " + (this.needed as string));
        this.hud.set_text("Message", "Collect the gems, then touch the flag.");
    }

    @on("ScoreChanged", "global")
    scored(who: Entity, score: int, delta: int): void {
        this.hud.set_text("Counter", "Gems " + (score as string) + " / " + (this.needed as string));
    }

    @on("MatchEnded", "global")
    async ended(won: boolean): Promise<void> {
        this.hud.set_text("Message", "You win!");
        await wait(3.0);
        game.restart_level();
    }
}
