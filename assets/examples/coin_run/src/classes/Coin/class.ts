// A coin turns where it stands. Whatever has a score and walks into it gets one
// point, the coin rings and goes away.
export default class Coin extends ScriptClass {
    taken: boolean = false;
    angle: number = 0.0;
    speed: number = 120.0;

    tick(delta: number): void {
        this.angle += delta * this.speed;
        if (this.angle >= 360.0) {
            this.angle -= 360.0;
        }
        Transform.of(this.entity).set_rotation_degrees(Vec3.new_(90.0, this.angle, 0.0));
    }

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
