//! The Render Graph window: the passes each live renderer runs, what each one
//! reads, writes and waits for, how long it took, and over which passes each
//! of the graph's textures lives. It draws a snapshot, taken when it opens and
//! on Refresh.

use engine_backend::services::render_runtimes::{self, GraphTimelineData};
use gpui::prelude::FluentBuilder;
use gpui::*;
use rust_i18n::t;
use ui::{
    button::{Button, ButtonVariants},
    h_flex, v_flex, ActiveTheme, IconName, Selectable, Sizable, TitleBar,
};
use ui_common::{chrome, tokens};

pub struct RenderGraphWindow {
    /// Each renderer's name and snapshot.
    graphs: Vec<(String, GraphTimelineData)>,
    renderer: usize,
    pass: Option<usize>,
    reading: bool,
}

impl RenderGraphWindow {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            graphs: Vec::new(),
            renderer: 0,
            pass: None,
            reading: false,
        };
        this.refresh(cx);
        this
    }

    /// Takes a new snapshot away from the UI thread: a renderer may be drawing.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.reading, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let graphs = cx
                .background_executor()
                .spawn(async { render_runtimes::global().graph_timelines() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.graphs = graphs;
                this.renderer = this.renderer.min(this.graphs.len().saturating_sub(1));
                this.pass = None;
                this.reading = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        chrome::toolbar(cx)
            .flex_wrap()
            .children(self.graphs.iter().enumerate().map(|(index, (name, _))| {
                Button::new(("renderer", index))
                    .small()
                    .ghost()
                    .label(name.clone())
                    .selected(index == self.renderer)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.renderer = index;
                        this.pass = None;
                        cx.notify();
                    }))
            }))
            .child(div().flex_1())
            .child(
                Button::new("refresh")
                    .small()
                    .ghost()
                    .icon(IconName::Refresh)
                    .tooltip(t!("RenderGraph.Refresh").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
    }

    fn passes(&self, graph: &GraphTimelineData, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let selected = self.pass.and_then(|pass| graph.passes.get(pass));
        let time = |ms: Option<f32>| ms.map_or_else(|| "-".to_owned(), |ms| format!("{ms:.3}"));
        let mut rows = Vec::with_capacity(graph.passes.len());
        for (index, pass) in graph.passes.iter().enumerate() {
            let is_selected = self.pass == Some(index);
            let waited_for = selected.is_some_and(|s| s.after.contains(&index));
            let waits_for_it = self.pass.is_some_and(|s| pass.after.contains(&s));
            let relation = if waited_for {
                t!("RenderGraph.RunsBefore").to_string()
            } else if waits_for_it {
                t!("RenderGraph.WaitsForIt").to_string()
            } else {
                String::new()
            };
            let theme = cx.theme();
            rows.push(
                v_flex()
                    .id(("pass", index))
                    .w_full()
                    .px_3()
                    .py_1()
                    .cursor_pointer()
                    .hover(|row| row.bg(theme.muted.opacity(0.5)))
                    .when(is_selected, |row| row.bg(theme.accent))
                    .when(waited_for || waits_for_it, |row| row.bg(theme.muted))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pass = (this.pass != Some(index)).then_some(index);
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .w_8()
                                    .flex_none()
                                    .font_family(tokens::MONO)
                                    .text_color(theme.muted_foreground)
                                    .child(index.to_string()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme.foreground)
                                    .when(is_selected, |name| name.font_weight(FontWeight::MEDIUM))
                                    .child(pass.name.clone()),
                            )
                            .child(div().text_color(theme.muted_foreground).child(relation))
                            .child(
                                div()
                                    .w_20()
                                    .flex_none()
                                    .font_family(tokens::MONO)
                                    .child(time(pass.cpu_ms)),
                            )
                            .child(
                                div()
                                    .w_20()
                                    .flex_none()
                                    .font_family(tokens::MONO)
                                    .child(time(pass.gpu_ms)),
                            ),
                    )
                    .when(is_selected, |row| {
                        let line = |label: String, value: String| {
                            div()
                                .pl_10()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{label}: {value}"))
                        };
                        let after = pass
                            .after
                            .iter()
                            .filter_map(|&i| graph.passes.get(i).map(|p| p.name.as_str()))
                            .collect::<Vec<_>>();
                        row.child(line(
                            t!("RenderGraph.Reads").to_string(),
                            pass.reads.join(", "),
                        ))
                        .child(line(
                            t!("RenderGraph.Writes").to_string(),
                            pass.writes.join(", "),
                        ))
                        .child(line(
                            t!("RenderGraph.WaitsFor").to_string(),
                            after.join(", "),
                        ))
                    })
                    .into_any_element(),
            );
        }
        rows
    }

    /// A row per texture, with a bar over the passes it is live in.
    fn textures(&self, graph: &GraphTimelineData, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let selected = self.pass.and_then(|pass| graph.passes.get(pass));
        let count = graph.passes.len().max(1) as f32;
        graph
            .resources
            .iter()
            .map(|texture| {
                let used = selected.is_some_and(|pass| {
                    pass.reads.contains(&texture.name) || pass.writes.contains(&texture.name)
                });
                // A texture kept for the next frame is live over every pass.
                let (first, last) = if texture.kept {
                    (0, graph.passes.len().saturating_sub(1))
                } else {
                    (texture.first_write_pass, texture.last_read_pass)
                };
                let mut size = format!(
                    "{}x{}x{} {}, {:.1} MB",
                    texture.width,
                    texture.height,
                    texture.layers,
                    texture.format_name,
                    texture.size_kb as f64 / 1024.0
                );
                if texture.kept {
                    size = format!("{size}, {}", t!("RenderGraph.Kept"));
                }
                h_flex()
                    .w_full()
                    .px_3()
                    .py_0p5()
                    .gap_2()
                    .text_xs()
                    .when(used, |row| row.bg(theme.muted))
                    .child(
                        div()
                            .w_48()
                            .flex_none()
                            .truncate()
                            .text_color(theme.foreground)
                            .child(texture.name.clone()),
                    )
                    .child(
                        div()
                            .w_72()
                            .flex_none()
                            .truncate()
                            .font_family(tokens::MONO)
                            .text_color(theme.muted_foreground)
                            .child(size),
                    )
                    .child(
                        div().flex_1().h_2().relative().bg(theme.border).child(
                            div()
                                .absolute()
                                .h_full()
                                .left(relative(first as f32 / count))
                                .w(relative((last.saturating_sub(first) + 1) as f32 / count))
                                .bg(theme.info),
                        ),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

impl Render for RenderGraphWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toolbar = self.toolbar(cx);
        let body = match self.graphs.get(self.renderer) {
            Some((_, graph)) => {
                let passes = self.passes(graph, cx);
                let textures = self.textures(graph, cx);
                let facts = format!(
                    "{}: {}  {}: {}  {}: {:.0} MB",
                    t!("RenderGraph.Passes"),
                    graph.passes.len(),
                    t!("RenderGraph.Textures"),
                    graph.resources.len(),
                    t!("RenderGraph.Memory"),
                    graph.physical_vram_kb as f64 / 1024.0
                );
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .child(chrome::titled_header(
                        IconName::Network,
                        t!("RenderGraph.PassColumns").to_string(),
                        cx,
                    ))
                    .child(
                        v_flex()
                            .id("passes")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .children(passes),
                    )
                    .child(chrome::titled_header(
                        IconName::Network,
                        t!("RenderGraph.Lifetimes").to_string(),
                        cx,
                    ))
                    .child(
                        v_flex()
                            .id("textures")
                            .h_64()
                            .flex_none()
                            .overflow_y_scroll()
                            .children(textures),
                    )
                    .child(chrome::status_bar(cx).text_xs().child(facts))
                    .into_any_element()
            }
            None => {
                let (title, next) = if self.reading {
                    (t!("RenderGraph.Reading"), String::new())
                } else {
                    (
                        t!("RenderGraph.NoRenderer"),
                        t!("RenderGraph.NoRendererNext").to_string(),
                    )
                };
                chrome::empty_state(IconName::Network, title.to_string(), next, cx)
                    .into_any_element()
            }
        };
        let theme = cx.theme();
        v_flex()
            .size_full()
            .bg(theme.background)
            .child(
                TitleBar::new().child(
                    h_flex().flex_1().items_center().child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(t!("RenderGraph.Title").to_string()),
                    ),
                ),
            )
            .child(toolbar)
            .child(body)
    }
}

#[window_manager::register_window]
impl window_manager::PulsarWindow for RenderGraphWindow {
    type Params = ();

    fn window_name() -> &'static str {
        "RenderGraphWindow"
    }

    fn window_options(_: &()) -> gpui::WindowOptions {
        window_manager::default_window_options(1100.0, 820.0)
    }

    fn build(_: (), _window: &mut gpui::Window, cx: &mut gpui::App) -> gpui::Entity<Self> {
        cx.new(Self::new)
    }
}
