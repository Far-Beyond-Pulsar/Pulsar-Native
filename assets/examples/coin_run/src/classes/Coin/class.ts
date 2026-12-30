// A coin: whatever has a score and walks into it gets one point, and the coin
// goes away.
export default class Coin extends ScriptClass {
    taken: boolean = false;

    @on("BeginOverlap", "self")
    touched(me: Entity, other: Entity): void {
        if (this.taken || !ScoreComponent.of(other).exists) {
            return;
        }
        this.taken = true;
        ScoreComponent.of(other).add_points(1);
        world.destroy(this.entity);
    }
}
