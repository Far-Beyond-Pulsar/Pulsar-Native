// Ground that hurts: each step into it takes health from what stepped in.
export default class Hazard extends ScriptClass {
    damage: number = 50.0;

    @on("BeginOverlap", "self")
    touched(me: Entity, other: Entity): void {
        if (HealthComponent.of(other).exists) {
            game.apply_damage(other, this.damage);
        }
    }
}
