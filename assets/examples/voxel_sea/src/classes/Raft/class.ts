// A raft that sails to where you stand on it: walk to its bow to go on, to a
// side to turn that way, to the middle to stop. Who swims by does not steer it.
export default class Raft extends ScriptClass {
    // How hard it pulls with you at its edge, in newtons.
    pull: number = 18000.0;
    // It listens to whoever is this near to its middle, in metres.
    deck: number = 3.2;
    // Whoever stands on it has their middle this far over its own, in metres.
    aboard: number = 0.6;
    @ownComponent body!: RigidBodyComponent;

    tick(delta: number): void {
        if (world.count_of_class("PlayerCharacter") == 0) {
            return;
        }
        let sailor: Entity = world.nearest_of_class("PlayerCharacter", this.entity);
        let here: Vec3 = Transform.of(this.entity).position;
        let to: Vec3 = Transform.of(sailor).position.sub(here);
        if (to.length > this.deck) {
            return;
        }
        // The planet's middle is the level's: up is away from it.
        let up: Vec3 = here.normalize;
        let over: number = to.dot(up);
        if (over < this.aboard) {
            return;
        }
        let along: Vec3 = to.sub(up.scale(over));
        this.body.add_force(along.scale(this.pull / this.deck));
    }
}
