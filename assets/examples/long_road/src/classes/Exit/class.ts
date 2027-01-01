// The end of the road: the player walking onto it wins.
export default class Exit extends ScriptClass {
    @on("BeginOverlap", "self")
    reached(me: Entity, other: Entity): void {
        if (other == game.player()) {
            game.end_match(true);
        }
    }
}
