// A beacon on the ground. The player who walks into it lights it: it rings,
// counts one point and goes away.
export default class Beacon extends ScriptClass {
    taken: boolean = false;

    @on("BeginOverlap", "self")
    touched(me: Entity, other: Entity): void {
        if (this.taken || !ScoreComponent.of(other).exists) {
            return;
        }
        this.taken = true;
        ScoreComponent.of(other).add_points(1);
        audio.play_sound("audio/coin.wav", false);
        world.destroy(this.entity);
    }
}
