//! Pop-out image viewer for chat images.
//!
//! Clicking an image in the AI chat opens (or focuses) a single shared window
//! that shows the clicked image with pan (drag) and zoom (scroll wheel).
//! Opening another image replaces the content of the one open window rather
//! than stacking windows; closing it via its titlebar lets the next click
//! reopen a fresh one.

use super::*;
use gpui::{
    point, px, App, Context, Entity, Global, MouseButton, MouseDownEvent, MouseMoveEvent,
    ObjectFit, Pixels, Render, ScrollDelta, ScrollWheelEvent, StyledImage as _, UpdateGlobal,
};
use ui::{InteractiveElementExt as _, TitleBar, TITLE_BAR_HEIGHT};
use window_manager::{default_window_options, WindowManager};

/// The `WindowRequest::Custom` type name for the viewer window. One shared
/// window: a second click replaces its content instead of opening another.
const VIEWER_WINDOW_TYPE: &str = "ChatImageViewer";

const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 10.0;
const DEFAULT_SIZE: (f32, f32) = (900., 650.);

/// Holds the viewer entity so a later click can replace the content of the
/// already-open pop-out instead of opening another window.
struct ViewerHolder(Option<Entity<ChatImageViewer>>);

impl Global for ViewerHolder {}

/// Open `image` (titled `name`) in the chat image viewer pop-out, creating
/// the window on first use and replacing its content afterwards.
pub(super) fn open_image_viewer(image: Arc<Image>, name: String, cx: &mut App) {
    // Without a WindowManager there is nowhere to pop out (headless tests).
    if cx.try_global::<WindowManager>().is_none() {
        return;
    }

    let request = window_manager::WindowRequest::Custom {
        type_name: VIEWER_WINDOW_TYPE,
    };
    let focused =
        WindowManager::update_global(cx, |wm, cx| wm.focus_window_by_request(&request, cx));
    if focused {
        if let Some(viewer) = cx
            .try_global::<ViewerHolder>()
            .and_then(|holder| holder.0.clone())
        {
            viewer.update(cx, |viewer, cx| viewer.show(image, name, cx));
        }
        return;
    }

    let viewer = cx.new(|cx| ChatImageViewer::new(image.clone(), name.clone(), cx));
    if cx.try_global::<ViewerHolder>().is_none() {
        cx.set_global(ViewerHolder(None));
    }
    ViewerHolder::update_global(cx, |holder, _| holder.0 = Some(viewer.clone()));

    let options = default_window_options(DEFAULT_SIZE.0, DEFAULT_SIZE.1);
    let _ = WindowManager::update_global(cx, move |wm, cx| {
        wm.create_window(
            request,
            options,
            move |window, cx| cx.new(|cx| ui::Root::new(viewer.clone().into(), window, cx)),
            cx,
        )
    });
}

/// A standalone GPUI window showing one image with drag-to-pan and
/// scroll-wheel zoom. Opened through [`open_image_viewer`].
pub struct ChatImageViewer {
    image: Option<Arc<Image>>,
    title: SharedString,
    /// Natural pixel size of the current image (width, height).
    natural: Option<(f32, f32)>,
    /// Zoom multiplier on top of fit-to-window; 1.0 shows the whole image.
    zoom: f32,
    /// Pan offset in screen pixels from the centered position.
    offset: gpui::Point<f32>,
    /// Last mouse position while the left button is held (pan tracking).
    last_mouse: Option<gpui::Point<Pixels>>,
}

impl ChatImageViewer {
    fn new(image: Arc<Image>, name: String, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            image: None,
            title: SharedString::default(),
            natural: None,
            zoom: 1.0,
            offset: point(0., 0.),
            last_mouse: None,
        };
        this.show(image, name, cx);
        this
    }

    /// Show `image` under the title `name`, reset to fit-to-window.
    fn show(&mut self, image: Arc<Image>, name: String, cx: &mut Context<Self>) {
        // Header-only decode for the natural size; a full decode would waste
        // time on large images just to read two numbers.
        let natural = image::ImageReader::new(std::io::Cursor::new(image.bytes.as_slice()))
            .with_guessed_format()
            .ok()
            .and_then(|reader| reader.into_dimensions().ok())
            .map(|(w, h)| (w as f32, h as f32));
        self.image = Some(image);
        self.title = name.into();
        self.natural = natural;
        self.zoom = 1.0;
        self.offset = point(0., 0.);
        self.last_mouse = None;
        cx.notify();
    }

    fn reset_view(&mut self, cx: &mut Context<Self>) {
        self.zoom = 1.0;
        self.offset = point(0., 0.);
        cx.notify();
    }
}

impl Render for ChatImageViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let size = window.bounds().size;
        let cw: f32 = size.width.into();
        let ch: f32 = (size.height - TITLE_BAR_HEIGHT).into();

        // Fit-to-window at zoom 1.0, then scale by the zoom multiplier.
        let (iw, ih) = self.natural.unwrap_or((16., 9.));
        let fit = if iw > 0. && ih > 0. {
            (cw / iw).min(ch / ih).max(f32::EPSILON)
        } else {
            f32::EPSILON
        };
        let zoom = self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let dw = iw * fit * zoom;
        let dh = ih * fit * zoom;

        // Keep at least half of the image on screen while panning.
        let max_ox = (cw + dw) / 2.;
        let max_oy = (ch + dh) / 2.;
        let left = (cw - dw) / 2. + self.offset.x.clamp(-max_ox, max_ox);
        let top = (ch - dh) / 2. + self.offset.y.clamp(-max_oy, max_oy);

        let image_layer = self.image.clone().map(|image| {
            div()
                .absolute()
                .w(px(dw))
                .h(px(dh))
                .left(px(left))
                .top(px(top))
                .child(gpui::img(image).size_full().object_fit(ObjectFit::Fill))
        });

        let canvas = div()
            .id("chat-image-viewer-canvas")
            .flex_1()
            .relative()
            .overflow_hidden()
            .bg(theme.background)
            // Drag to pan. Panning follows the held button rather than a flag
            // so a mouse-up outside the element cannot strand it in drag mode.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, _| {
                    this.last_mouse = Some(ev.position);
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.last_mouse = None;
                    return;
                }
                if let Some(last) = this.last_mouse.replace(ev.position) {
                    this.offset.x += f32::from(ev.position.x - last.x);
                    this.offset.y += f32::from(ev.position.y - last.y);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.last_mouse = None;
                }),
            )
            // Double-click resets to fit-to-window.
            .on_double_click(cx.listener(|this, _, _, cx| this.reset_view(cx)))
            // Scroll wheel zooms around the container center.
            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| {
                let dy = match &ev.delta {
                    ScrollDelta::Pixels(p) => f32::from(p.y) / 100.,
                    ScrollDelta::Lines(l) => l.y,
                };
                if dy == 0. {
                    return;
                }
                let old = this.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
                let next = (old * (-dy * 0.15).exp()).clamp(MIN_ZOOM, MAX_ZOOM);
                // Keep the centered point fixed: scale the pan with the zoom.
                let ratio = next / old;
                this.offset.x *= ratio;
                this.offset.y *= ratio;
                this.zoom = next;
                cx.notify();
            }))
            .children(image_layer);

        v_flex()
            .size_full()
            .bg(theme.background)
            .child(TitleBar::new().child(self.title.clone()))
            .child(canvas)
    }
}
