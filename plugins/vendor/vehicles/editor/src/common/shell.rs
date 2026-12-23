//! Where the parts of a vehicle editor lie: the toolbar, the messages about
//! the file, the work in the middle with the bench under it, the inspector at
//! the right and the status bar. In a pane too narrow for two columns they
//! are one, which scrolls.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Div, EntityId, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, StatefulInteractiveElement as _, Styled as _, canvas, div, px,
};
use ui::{ActiveTheme as _, h_flex, v_flex};

/// Narrower than this, the inspector lies under the rest.
const ONE_COLUMN: f32 = 640.0;
/// Narrower than this, the inspector takes less.
const WIDE: f32 = 1100.0;

/// How wide the editor's pane was when last drawn.
#[derive(Clone, Default)]
pub struct Width(Rc<Cell<Pixels>>);

pub struct Shell {
    pub toolbar: AnyElement,
    pub banners: Vec<AnyElement>,
    pub centre: AnyElement,
    pub bench: AnyElement,
    pub inspector: AnyElement,
    pub status: AnyElement,
}

impl Shell {
    /// `view` is drawn again when its pane changes width.
    pub fn element(self, width: &Width, view: EntityId, cx: &App) -> Div {
        let border = cx.theme().border;
        let now = f32::from(width.0.get());
        // Not measured yet: as in a wide pane.
        let narrow = now > 0.0 && now < ONE_COLUMN;
        let inspector = div().flex_none().border_color(border);
        let body = if narrow {
            v_flex()
                .id("vehicle-editor-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(div().h(px(280.0)).flex_none().child(self.centre))
                .child(div().flex_none().child(self.bench))
                .child(inspector.w_full().border_t_1().child(self.inspector))
                .into_any_element()
        } else {
            let side = if now > 0.0 && now < WIDE {
                285.0
            } else {
                320.0
            };
            h_flex()
                .flex_1()
                .min_h_0()
                .items_stretch()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().flex_1().min_h_0().child(self.centre))
                        .child(div().flex_none().child(self.bench)),
                )
                .child(
                    inspector
                        .id("vehicle-editor-inspector")
                        .w(px(side))
                        .h_full()
                        .border_l_1()
                        .overflow_y_scroll()
                        .child(self.inspector),
                )
                .into_any_element()
        };
        let cell = width.0.clone();
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .w_full()
                    .flex_none()
                    .flex_wrap()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .child(self.toolbar),
            )
            .children(self.banners)
            .child(body)
            .child(self.status)
            .child(
                canvas(
                    move |bounds, window, _| {
                        if cell.replace(bounds.size.width) != bounds.size.width {
                            window.on_next_frame(move |_, cx| cx.notify(view));
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }
}
