// The rules of Coin Run. One object in the level has this class. It counts coins
// and lives, decides when the match is won or lost, and drives the HUD.
//
// The other classes only report what happens to them. To change the game, change
// this file: the numbers below are the whole balance of it.
export default class Rules extends ScriptClass {
    @ownComponent hud!: WidgetComponent;

    needed: int = 5;
    coins: int = 0;
    lives: int = 3;
    over: boolean = false;

    begin_play(): void {
        this.show_counts();
        this.hud.set_text("Message", "Collect the coins. Keep off the lava.");
    }

    // The health bar follows the player's character.
    tick(delta: number): void {
        let player: Entity = game.player();
        if (HealthComponent.of(player).exists) {
            this.hud.set_number("Health", HealthComponent.of(player).get_health / 100.0);
        }
    }

    // A coin adds a point to whoever took it.
    @on("ScoreChanged", "global")
    scored(who: Entity, score: int, delta: int): void {
        if (this.over) {
            return;
        }
        this.coins += delta;
        this.show_counts();
        if (this.coins >= this.needed) {
            this.over = true;
            game.end_match(true);
        }
    }

    @on("Died", "global")
    async died(who: Entity): Promise<void> {
        if (this.over) {
            return;
        }
        this.lives -= 1;
        this.show_counts();
        if (this.lives <= 0) {
            this.over = true;
            game.end_match(false);
            return;
        }
        this.hud.set_text("Message", "You burned. Try again.");
        await wait(1.5);
        game.respawn_player();
        this.hud.set_text("Message", "");
    }

    @on("MatchEnded", "global")
    async ended(won: boolean): Promise<void> {
        this.hud.set_text("Message", won ? "You win!" : "Game over.");
        await wait(4.0);
        game.restart_level();
    }

    show_counts(): void {
        this.hud.set_text("Coins", "Coins " + (this.coins as string) + " / " + (this.needed as string));
        this.hud.set_text("Lives", "Lives " + (this.lives as string));
    }
}
