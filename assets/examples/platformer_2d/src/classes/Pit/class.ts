// Below the gap: falling in starts the level again.
export default class Pit extends ScriptClass {
    @on("physics2d::Collider2DComponent.trigger_enter", "self")
    fell(me: Entity, component: Entity, other: Entity): void {
        if (ScoreComponent.of(other).exists) {
            game.restart_level();
        }
    }
}
