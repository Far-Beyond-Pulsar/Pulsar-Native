//! A chart whose points can be dragged: what every one of them does with the
//! pointer. The inspector has the same values for the keyboard.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, Bounds, Context, DispatchPhase, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Styled as _,
    Window, canvas, div, px,
};

/// How close to a point the pointer takes hold of it.
const REACH: f32 = 16.0;

pub trait DragChart: Sized + 'static {
    /// Where it was last drawn.
    fn bounds(&self) -> &Rc<Cell<Bounds<Pixels>>>;
    fn is_dragging(&self) -> bool;
    /// The pointer went down here.
    fn press(&mut self, at: Point<Pixels>, cx: &mut Context<Self>);
    /// It moved here, held.
    fn pull(&mut self, at: Point<Pixels>, cx: &mut Context<Self>);
    fn let_go(&mut self, cx: &mut Context<Self>);
    fn paint(&self, window: &mut Window, cx: &mut App);
}

/// The one of `handles` the pointer takes hold of at `at`.
pub fn nearest<H>(
    handles: impl IntoIterator<Item = (H, Point<Pixels>)>,
    at: Point<Pixels>,
) -> Option<H> {
    let far = |to: Point<Pixels>| {
        let off = at - to;
        f32::from(off.x).hypot(f32::from(off.y))
    };
    let near = handles.into_iter().map(|(handle, to)| (handle, far(to)));
    near.filter(|(_, far)| *far <= REACH)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(handle, _)| handle)
}

/// The chart's element; `id` is also its test selector.
pub fn element<V: DragChart>(
    chart: &V,
    id: &'static str,
    cx: &mut Context<V>,
) -> impl IntoElement + use<V> {
    let (view, cell) = (cx.entity(), chart.bounds().clone());
    let entity = view.entity_id();
    let dragging = chart.is_dragging();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .size_full()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, cx| this.press(event.position, cx)),
        )
        .child(
            canvas(
                move |bounds, window, _| {
                    if cell.replace(bounds) != bounds {
                        window.on_next_frame(move |_, cx| cx.notify(entity));
                    }
                },
                move |_, (), window, cx| {
                    // Read only here: painting changes nothing.
                    view.update(cx, |this, cx| this.paint(window, cx));
                    if !dragging {
                        return;
                    }
                    // Followed over the whole window until let go.
                    let pulled = view.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            pulled.update(cx, |this, cx| match event.pressed_button {
                                Some(MouseButton::Left) => this.pull(event.position, cx),
                                _ => this.let_go(cx),
                            });
                        }
                    });
                    let freed = view.clone();
                    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            freed.update(cx, |this, cx| this.let_go(cx));
                        }
                    });
                },
            )
            .size_full(),
        )
}

#[cfg(test)]
mod tests {
    use super::nearest;
    use gpui::{point, px};

    #[::core::prelude::v1::test]
    fn the_pointer_takes_the_nearest_point_within_reach() {
        let handles = [
            ('a', point(px(0.0), px(0.0))),
            ('b', point(px(20.0), px(0.0))),
        ];
        assert_eq!(nearest(handles, point(px(12.0), px(0.0))), Some('b'));
        assert_eq!(nearest(handles, point(px(10.0), px(40.0))), None);
    }
}
