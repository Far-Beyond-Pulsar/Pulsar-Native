// The flag wins the level for a hero that has every gem.
export default class Flag extends ScriptClass {
    needed: int = 4;

    @on("physics2d::Collider2DComponent.trigger_enter", "self")
    touched(me: Entity, component: Entity, other: Entity): void {
        if (ScoreComponent.of(other).exists && ScoreComponent.of(other).get_score >= this.needed) {
            game.end_match(true);
        }
    }
}
