//! The panel export the VR editor shows panels with, through the UI framework's
//! public API and its real GPU renderer. Skips without a GPU adapter.

use std::cell::Cell;
use std::rc::Rc;

use gpui::headless::HeadlessWindow;
use gpui::{
    div, point, px, rgb, size, AnyView, AppContext as _, Context, Entity, ExportedTexture,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, StyleRefinement,
    Styled as _, TestAppContext, TextureExport, Window,
};

/// The exported panel: red, with a green button in its top-left corner.
struct PanelContent {
    clicks: Rc<Cell<u32>>,
    renders: Rc<Cell<u32>>,
}

impl Render for PanelContent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let clicks = self.clicks.clone();
        div().size_full().bg(rgb(0xff0000)).child(
            div()
                .w(px(30.))
                .h(px(20.))
                .bg(rgb(0x00ff00))
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    clicks.set(clicks.get() + 1)
                }),
        )
    }
}

struct Root {
    export: TextureExport,
    content: Entity<PanelContent>,
    shown: bool,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The export wraps a cached view: replayed frames must keep it.
        let panel = self.shown.then(|| {
            div()
                .absolute()
                .left(px(40.))
                .top(px(30.))
                .w(px(100.))
                .h(px(60.))
                .child(
                    self.export.wrap(
                        AnyView::from(self.content.clone())
                            .cached(StyleRefinement::default().w(px(100.)).h(px(60.))),
                    ),
                )
        });
        div().size_full().bg(rgb(0x0000ff)).children(panel)
    }
}

/// The texture as RGBA pixels, whatever the frame's channel order.
fn read(headless: &HeadlessWindow, image: &ExportedTexture) -> Vec<[u8; 4]> {
    let (device, queue) = headless.gpu();
    let stride = (image.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(stride * image.height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        image.texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        image.texture.size(),
    );
    queue.submit([encoder.finish()]);
    let (sender, receiver) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            sender.send(result).expect("receiver alive")
        });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("device poll");
    receiver.recv().expect("mapped").expect("map succeeded");
    let bgra = matches!(
        image.texture.format(),
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    );
    let data = buffer.slice(..).get_mapped_range().expect("mapped range");
    data.chunks(stride as usize)
        .flat_map(|row| row[..image.width as usize * 4].chunks(4))
        .map(|p| {
            if bgra {
                [p[2], p[1], p[0], p[3]]
            } else {
                [p[0], p[1], p[2], p[3]]
            }
        })
        .collect()
}

#[gpui::test]
fn an_exported_element_arrives_as_a_texture_and_takes_clicks(cx: &mut TestAppContext) {
    let export = TextureExport::new();
    let clicks = Rc::new(Cell::new(0));
    let renders = Rc::new(Cell::new(0));
    let root = cx.open_window(size(px(200.), px(150.)), {
        let (export, clicks, renders) = (export.clone(), clicks.clone(), renders.clone());
        move |_, cx| Root {
            export,
            content: cx.new(|_| PanelContent { clicks, renders }),
            shown: true,
        }
    });
    let Some(headless) = HeadlessWindow::attach(root, cx) else {
        eprintln!("skipped: no GPU adapter");
        return;
    };
    headless.draw(cx, false);

    let image = export.latest().expect("exported after a frame");
    assert!(export.is_on_screen());
    let bounds = export.window_bounds().expect("on screen");
    assert_eq!(bounds.origin, point(px(40.), px(30.)));
    let scale = image.width as f32 / 100.;
    assert_eq!(image.height, (60. * scale).round() as u32);
    let pixels = read(&headless, &image);
    let at =
        |x: f32, y: f32| pixels[((y * scale) as u32 * image.width + (x * scale) as u32) as usize];
    // Its own content only: the nested view's red and its button, none of
    // the blue around it.
    assert_eq!(at(5., 5.), [0, 255, 0, 255]);
    assert_eq!(at(80., 40.), [255, 0, 0, 255]);
    assert_eq!(at(99., 59.), [255, 0, 0, 255]);

    // Redrawing the root alone replays the cached view; the export stays.
    let rendered = renders.get();
    root.update(cx, |_, _, cx| cx.notify())
        .expect("window update");
    headless.draw(cx, false);
    assert_eq!(renders.get(), rendered, "the content was replayed");
    let next = export.latest().expect("still exported");
    assert!(next.version > image.version && export.is_on_screen());

    // A point of the texture, sent to the window, reaches what is there.
    headless.click(cx, bounds.origin + point(px(10.), px(10.)));
    assert_eq!(clicks.get(), 1);
    headless.click(cx, bounds.origin + point(px(60.), px(40.)));
    assert_eq!(clicks.get(), 1);

    root.update(cx, |root, _, cx| {
        root.shown = false;
        cx.notify();
    })
    .expect("window update");
    headless.draw(cx, false);
    assert!(!export.is_on_screen());
    assert!(export.window_bounds().is_none());
    assert!(export.latest().is_some(), "keeps what it last showed");
}
