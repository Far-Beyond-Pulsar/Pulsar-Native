// A raft that sails to where you stand on it: walk to its bow to go on, to a
// side to turn that way, to the middle to stop.
export default class Raft extends ScriptClass {
    // How hard it pulls with you at its edge, in newtons.
    pull: number = 9000.0;
    // It listens to whoever is this near to its middle, in metres.
    deck: number = 3.2;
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
        let along: Vec3 = to.sub(up.scale(to.dot(up)));
        this.body.add_force(along.scale(this.pull / this.deck));
    }
}
