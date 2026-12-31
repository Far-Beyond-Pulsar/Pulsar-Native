// A switch: used once, it drops and can no longer be used.
export default class Switch extends ScriptClass {
    @on("Interacted", "self")
    used(me: Entity, by: Entity): void {
        InteractableComponent.of(this.entity).set_enabled(false);
        let at: Vec3 = Transform.of(this.entity).position;
        Transform.of(this.entity).set_position(Vec3.new_(at.x, at.y - 0.3, at.z));
    }
}
