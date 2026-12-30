// The door counts the switches that are thrown and slides up when it has enough.
// Its body is kinematic, so its collider goes with it.
export default class Door extends ScriptClass {
    needed: int = 3;
    thrown: int = 0;
    lifted: number = 0.0;
    height: number = 3.2;
    speed: number = 1.5;

    @on("Interacted", "global")
    used(what: Entity, by: Entity): void {
        this.thrown += 1;
    }

    tick(delta: number): void {
        if (this.thrown < this.needed || this.lifted >= this.height) {
            return;
        }
        let step: number = delta * this.speed;
        this.lifted += step;
        let at: Vec3 = Transform.of(this.entity).position;
        Transform.of(this.entity).set_position(Vec3.new_(at.x, at.y + step, at.z));
    }
}
