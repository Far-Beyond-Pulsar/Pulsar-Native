// A gem: whatever has a score and touches it gets one point.
export default class Gem extends ScriptClass {
    taken: boolean = false;

    @on("physics2d::Collider2DComponent.trigger_enter", "self")
    touched(me: Entity, component: Entity, other: Entity): void {
        if (this.taken || !ScoreComponent.of(other).exists) {
            return;
        }
        this.taken = true;
        ScoreComponent.of(other).add_points(1);
        world.destroy(this.entity);
    }
}
