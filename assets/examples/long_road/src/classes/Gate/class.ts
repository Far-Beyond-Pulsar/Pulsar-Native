// Stands in the middle of a tunnel. The next level begins in the middle of a
// tunnel that looks the same, so the player does not see the change.
export default class Gate extends ScriptClass {
    // Set for each gate in its level.
    next: string = "";
    opened: boolean = false;

    @on("BeginOverlap", "self")
    reached(me: Entity, other: Entity): void {
        if (other == game.player() && !this.opened) {
            this.opened = true;
            game.load_level(this.next);
        }
    }
}
