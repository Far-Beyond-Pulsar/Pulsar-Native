// The player's character. Its PlayerInputComponent names the Gameplay plugin's
// mapping, so A and D (or the left stick) walk and Space jumps.
// Character2DComponent turns that into movement and keeps the camera on it.
export default class Hero extends ScriptClass {
    @ownComponent walker!: Character2DComponent;

    @on("input::IA_Move.triggered", "self")
    move(me: Entity, value: number, x: number, y: number, z: number, elapsed: number, triggered_for: number): void {
        this.walker.set_move_input(x);
    }

    @on("input::IA_Move.completed", "self")
    stop(me: Entity, value: number, x: number, y: number, z: number, elapsed: number, triggered_for: number): void {
        this.walker.set_move_input(0.0);
    }

    @on("input::IA_Jump.triggered", "self")
    jump(me: Entity, value: number, x: number, y: number, z: number, elapsed: number, triggered_for: number): void {
        this.walker.set_jump(true);
    }
}
