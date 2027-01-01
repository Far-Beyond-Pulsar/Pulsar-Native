//! The level's render pipeline: an asset picked in World Settings, first
//! section. The picker is the editor's shared [`AssetPicker`]: the project's
//! `.rendergraph` assets, plus the ones plugins provide in their folders (the
//! shipped pipelines are `plugins/Default Pipelines/default/*.rendergraph`).
//! "None" is a valid choice, and the default of a new level: nothing runs,
//! and the viewport says so.

use gpui::{prelude::*, *};
use rust_i18n::t;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme, Icon, IconName, Sizable,
};
use ui_common::{tokens::ICON_ROW, AssetPickedEvent, AssetPicker, AssetQuery};

use super::{mark_world_settings_dirty, WorldSettingsPanelImpl};
use crate::WorldSettingsPanel;
use engine_backend::subsystems::render::helio_renderer::pipelines;

/// The picker and what it was made from; it is made again when either changes,
/// since an [`AssetPicker`] reads its items when it is created.
pub(super) struct PipelinePicker {
    picker: Entity<AssetPicker>,
    /// The registered pipelines in plugin folders, listed beside the project's
    /// own render graphs.
    offered: Vec<String>,
    /// [`WorldSettingsPanelImpl::render_graph_epoch`] it was made at.
    epoch: u64,
    _subscription: Subscription,
}

/// The plugin whose folder holds the pipeline `id`, if one does.
fn provider_of(id: &str) -> Option<&str> {
    id.strip_prefix(engine_fs::virtual_fs::PLUGINS_FOLDER)?
        .strip_prefix('/')?
        .split('/')
        .next()
}

/// Where a pipeline came from, as the panel says it.
fn origin_text(id: &str) -> String {
    match provider_of(id) {
        Some(plugin) => t!("LevelEditor.WorldSettings.ProvidedBy", plugin = plugin).to_string(),
        None => t!("LevelEditor.WorldSettings.ProjectRenderGraph").to_string(),
    }
}

/// What a pipeline without a G-buffer does not show; `None` when it leaves
/// nothing out.
fn left_out_text(left_out: &[String]) -> Option<String> {
    (!left_out.is_empty()).then(|| {
        format!(
            "This pipeline has no G-buffer, so it leaves out the steps that need one: {}. \
             Choose a pipeline with a G-buffer, such as Deferred, to see what they draw.",
            left_out.join(", ")
        )
    })
}

/// What a forward-lit pipeline draws the slower way; `None` when there is no
/// such kind.
fn through_gbuffer_text(kinds: &[String]) -> Option<String> {
    (!kinds.is_empty()).then(|| {
        format!(
            "A level with any of these is slower to draw, because this pipeline adds a G-buffer \
             for them: {}.",
            kinds.join(", ")
        )
    })
}

impl WorldSettingsPanelImpl {
    /// The pipelines plugins provide in their folders, by id (the picker
    /// lists the project's own render graphs itself).
    fn offered_pipeline_ids() -> Vec<String> {
        pipelines::list_pipelines()
            .into_iter()
            .filter(|pipeline| provider_of(&pipeline.id).is_some())
            .map(|pipeline| pipeline.id)
            .collect()
    }

    /// Keeps the picker in step with what is offered and what the project holds.
    fn ensure_pipeline_picker(
        &mut self,
        selected: &str,
        window: &mut Window,
        cx: &mut Context<WorldSettingsPanel>,
    ) -> Entity<AssetPicker> {
        let offered = Self::offered_pipeline_ids();
        if let Some(existing) = &self.pipeline_picker {
            if existing.offered == offered && existing.epoch == self.render_graph_epoch {
                if existing.picker.read(cx).selected_path() != selected {
                    existing
                        .picker
                        .update(cx, |picker, _| picker.set_selected_path(selected));
                }
                return existing.picker.clone();
            }
        }
        let project_root = engine_state::get_project_path().map(std::path::PathBuf::from);
        let picker = cx.new(|cx| {
            AssetPicker::new(
                selected,
                offered.clone(),
                project_root,
                vec![AssetQuery::extension(pipelines::RENDER_GRAPH_EXTENSION)],
                window,
                cx,
            )
        });
        let subscription = cx.subscribe(&picker, |panel, picker, _: &AssetPickedEvent, cx| {
            let id = picker.read(cx).selected_path().to_owned();
            panel.world_settings.select_pipeline(Some(id), cx);
        });
        self.pipeline_picker = Some(PipelinePicker {
            picker: picker.clone(),
            offered,
            epoch: self.render_graph_epoch,
            _subscription: subscription,
        });
        picker
    }

    pub(super) fn render_pipeline_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<WorldSettingsPanel>,
    ) -> AnyElement {
        let requested = self
            .state
            .read()
            .scene
            .world_settings
            .render_pipeline
            .clone();
        let picker = self.ensure_pipeline_picker(requested.as_deref().unwrap_or(""), window, cx);
        // What the engine runs for it: the pipeline, or why none does.
        let state = pipelines::pipeline_state(requested.as_deref());
        let info = state.id().and_then(|id| {
            pipelines::list_pipelines()
                .into_iter()
                .find(|pipeline| pipeline.id == id)
        });
        let display = match (&requested, &info) {
            (None, _) => t!("LevelEditor.Common.None").to_string(),
            (_, Some(info)) => info.label.clone(),
            (Some(id), None) => id.clone(),
        };
        let muted = cx.theme().muted_foreground;
        let problem = state.reason();
        let detail = match (&problem, &info) {
            (Some(reason), _) => reason.clone(),
            (None, Some(info)) => {
                format!("{}. {}", origin_text(&info.id), info.description)
            }
            (None, None) => String::new(),
        };
        let detail_color = if problem.is_some() {
            cx.theme().warning
        } else {
            muted
        };
        let left_out = info
            .as_ref()
            .and_then(|info| left_out_text(&pipelines::left_out_of(&info.id)));
        let through_gbuffer = info
            .as_ref()
            .and_then(|info| through_gbuffer_text(&pipelines::through_gbuffer_of(&info.id)));
        let entity = cx.entity();

        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(t!("LevelEditor.WorldSettings.Pipeline").to_string()),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(AssetPicker::control(
                                picker.clone(),
                                "render-pipeline",
                                Corner::BottomRight,
                                Button::new("render-pipeline-trigger").small().ghost(),
                                display,
                            ))
                            .when(requested.is_some(), |row| {
                                row.child(
                                    Button::new("render-pipeline-clear")
                                        .label(t!("LevelEditor.Common.None"))
                                        .small()
                                        .ghost()
                                        .tooltip(t!("LevelEditor.WorldSettings.NoPipelineTooltip"))
                                        .on_click(move |_, _window, cx| {
                                            picker.update(cx, |picker, _| {
                                                picker.set_selected_path(String::new())
                                            });
                                            entity.update(cx, |panel, cx| {
                                                panel.world_settings.select_pipeline(None, cx)
                                            });
                                        }),
                                )
                            }),
                    ),
            )
            .child(div().text_xs().text_color(detail_color).child(detail))
            .children(through_gbuffer.map(|text| div().text_xs().text_color(muted).child(text)))
            .children(left_out.map(|text| {
                h_flex()
                    .items_start()
                    .gap_2()
                    .text_xs()
                    .text_color(cx.theme().warning)
                    .child(Icon::new(IconName::TriangleAlert).size(ICON_ROW))
                    .child(div().flex_1().min_w_0().child(text))
            }))
            .into_any_element()
    }

    /// Remakes the picker when a `.rendergraph` changes. The engine compiles
    /// the project's render graphs into pipelines itself
    /// (`pipelines::ensure_project_pipelines`, and its watcher), before any
    /// renderer asks for one; the picker only follows. Registering reads the
    /// project through the VFS, off the UI thread.
    pub(super) fn watch_render_graphs(&self, cx: &mut Context<WorldSettingsPanel>) {
        let mut events = engine_fs::subscribe();
        cx.spawn(async move |this, cx| {
            let mut reload = true;
            loop {
                if reload {
                    cx.background_executor()
                        .spawn(async move { pipelines::ensure_project_pipelines() })
                        .await;
                    cx.update(|cx| {
                        let _ = this.update(cx, |panel, cx| {
                            panel.world_settings.render_graph_epoch += 1;
                            cx.notify();
                        });
                    });
                }
                let Ok(event) = events.recv().await else {
                    reload = false;
                    continue;
                };
                reload = event.path.extension().and_then(|e| e.to_str())
                    == Some(pipelines::RENDER_GRAPH_EXTENSION);
            }
        })
        .detach();
    }

    /// Stores the picked pipeline in the level; `None` is no pipeline.
    pub(super) fn select_pipeline(
        &mut self,
        id: Option<String>,
        cx: &mut Context<WorldSettingsPanel>,
    ) {
        let mut state = self.state.write();
        let settings = &mut state.scene.world_settings;
        settings.render_pipeline = id.filter(|id| !id.is_empty());
        settings.pipeline_version = pipelines::PIPELINE_VERSION;
        mark_world_settings_dirty(&mut state);
        cx.notify();
    }
}
