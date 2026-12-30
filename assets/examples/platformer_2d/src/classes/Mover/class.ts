// A platform that goes back and forth between `left` and `right`. Its body is
// kinematic, so it follows the transform written here and carries the hero.
export default class Mover extends ScriptClass {
    left: number = 1.4;
    right: number = 4.6;
    speed: number = 1.5;
    direction: number = -1.0;

    tick(delta: number): void {
        let at: Vec3 = Transform.of(this.entity).position;
        let x: number = at.x + this.direction * this.speed * delta;
        if (x <= this.left) {
            x = this.left;
            this.direction = 1.0;
        }
        if (x >= this.right) {
            x = this.right;
            this.direction = -1.0;
        }
        Transform.of(this.entity).set_position(Vec3.new_(x, at.y, at.z));
    }
}
