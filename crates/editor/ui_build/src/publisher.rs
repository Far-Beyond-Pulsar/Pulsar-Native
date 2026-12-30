//! The toolbar's publish control: a split control like the Play and device
//! ones, on the other end of the toolbar.
//!
//! The left half publishes the selected build configuration with the selected
//! publisher (after asking); the chevron opens [`PublisherPicker`]. A
//! publisher stays greyed until its plugin says its configuration is complete,
//! and every row can open that configuration. The checks run off the UI
//! thread, again whenever a publisher's settings or the enabled plugins change
//! and each time the list is opened.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use ui_common::tokens;

use engine_state::build_config::{BuildConfiguration, BuildConfigurations, build_configurations};
use engine_state::playback::{PlayPhase, PlaybackState};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AsyncApp, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    Image, ImageFormat, InteractiveElement as _, IntoElement, MouseButton, ObjectFit,
    ParentElement as _, Render, SharedString, Styled as _, StyledImage as _, Task, Window, div,
    img, px,
};
use pulsar_platforms::{PublisherState, Publishers, check_publishers, publisher, publishers};
use pulsar_settings::project::Watch;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::modal::ModalButtonProps;
use ui::popover::Popover;
use ui::{
    ActiveTheme as _, ContextModal as _, Disableable as _, Icon, IconName, Sizable as _, h_flex,
    v_flex,
};

use crate::button::shorten;

/// How often changed settings are looked for: atomic loads, nothing else
/// until something changed.
const LOOK_EVERY: Duration = Duration::from_millis(750);

/// A check is running.
static CHECKING: AtomicBool = AtomicBool::new(false);
/// Something changed while one was running.
static STALE: AtomicBool = AtomicBool::new(false);

/// Check every publisher again, off the UI thread.
pub fn refresh(cx: &mut App) {
    let Some(project) = engine_state::get_project_path().map(PathBuf::from) else {
        return;
    };
    if CHECKING.swap(true, Ordering::AcqRel) {
        STALE.store(true, Ordering::Release);
        return;
    }
    let executor = cx.background_executor().clone();
    let description = editor_task_queue::TaskDescription::new(
        t!("Build.Publish.CheckTask").to_string(),
        "Publish",
        editor_task_queue::TaskDuration::Short,
    );
    cx.spawn(async move |cx: &mut AsyncApp| {
        editor_task_queue::tracked(description, async move {
            let list = executor
                .spawn(async move { check_publishers(&project) })
                .await;
            publishers().update(|publishers| publishers.checked(list));
        })
        .await;
        CHECKING.store(false, Ordering::Release);
        if STALE.swap(false, Ordering::AcqRel) {
            cx.update(refresh);
        }
    })
    .detach();
}

/// What the last check depended on.
#[derive(Default)]
struct Seen {
    project: Option<String>,
    plugins: u64,
    settings: Vec<Watch>,
}

impl Seen {
    /// Whether the publishers need checking again.
    fn changed(&mut self) -> bool {
        let project = engine_state::get_project_path();
        let plugins = pulsar_plugins::generation();
        let moved = project != self.project || plugins != self.plugins;
        if moved {
            self.project = project;
            self.plugins = plugins;
            let config = engine_state::settings::global_config();
            self.settings = pulsar_plugins::registered::<pulsar_platforms::Publisher>()
                .map(|publisher| Watch::new(config, publisher.id))
                .collect();
        }
        // Every watch is taken, so one change is one check.
        #[expect(
            clippy::unnecessary_fold,
            reason = "`any` would stop at the first change"
        )]
        let edited = self
            .settings
            .iter()
            .fold(false, |edited, watch| watch.take() || edited);
        moved || edited
    }
}

/// The logo a publisher's plugin registered, or the generic one.
fn logo(state: &PublisherState, size: f32) -> AnyElement {
    static IMAGES: OnceLock<Mutex<HashMap<usize, Arc<Image>>>> = OnceLock::new();
    let icon = pulsar_plugins::plugin_of(state.origin)
        .and_then(|plugin| pulsar_plugins::icon_of(&plugin.id));
    let Some(icon) = icon else {
        return Icon::new(IconName::Package)
            .size(px(size))
            .into_any_element();
    };
    let format = match icon.format {
        pulsar_plugins::IconFormat::Png => ImageFormat::Png,
        pulsar_plugins::IconFormat::Jpeg => ImageFormat::Jpeg,
        pulsar_plugins::IconFormat::Webp => ImageFormat::Webp,
        pulsar_plugins::IconFormat::Svg => ImageFormat::Svg,
    };
    let image = IMAGES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .entry(icon.bytes.as_ptr() as usize)
        .or_insert_with(|| Arc::new(Image::from_bytes(format, icon.bytes.to_vec())))
        .clone();
    img(image)
        .size(px(size))
        .flex_shrink_0()
        .object_fit(ObjectFit::Contain)
        .into_any_element()
}

/// Where publishing with `state` would go. Reads only settings held in memory.
fn destination(state: &PublisherState) -> String {
    let project = engine_state::get_project_path().map(PathBuf::from);
    publisher(state.id)
        .zip(project)
        .map(|(publisher, project)| (publisher.destination)(&project))
        .unwrap_or_default()
}

/// Open the project settings page of the publisher's plugin.
fn configure(state: &PublisherState, cx: &mut App) {
    let project = engine_state::get_project_path().map(PathBuf::from);
    let page = pulsar_plugins::plugin_of(state.origin)
        .map_or_else(|| state.label.to_owned(), |plugin| plugin.name.clone());
    ui_settings::ProjectSettingsWindow::open_page(project, page, cx);
}

/// Ask, then build the configuration and upload it.
fn confirm_publish(id: &'static str, window: &mut Window, cx: &mut App) {
    let Some(publisher) = publisher(id) else {
        return;
    };
    let Some(config) = build_configurations().read().selected().cloned() else {
        return;
    };
    let project = engine_state::get_project_path().map(PathBuf::from);
    let destination = project.map_or_else(String::new, |p| (publisher.destination)(&p));
    let title = t!("Build.Publish.ConfirmTitle", publisher = publisher.label).to_string();
    let body = t!(
        "Build.Publish.ConfirmBody",
        configuration = config.name,
        profile = config.profile.label(),
        destination = destination
    )
    .to_string();
    window.open_modal(cx, move |modal, _, _| {
        let config: BuildConfiguration = config.clone();
        modal
            .confirm()
            .title(title.clone())
            .button_props(
                ModalButtonProps::default().ok_text(t!("Build.Publish.Button").to_string()),
            )
            .child(div().text_sm().child(body.clone()))
            .on_ok(move |_, window, cx| {
                crate::runner::publish_configuration(&config, publisher, window, cx);
                true
            })
    });
}

/// Render the publish split control.
pub fn publish_button(
    list: &Publishers,
    configs: &BuildConfigurations,
    state: &PlaybackState,
    picker: &Entity<PublisherPicker>,
) -> impl IntoElement {
    let busy = state.build_running || state.game_running || state.phase != PlayPhase::Stopped;
    let selected = list.selected();
    let config = configs.selected();

    let tooltip = match (selected, config) {
        (None, _) if list.list().is_empty() => t!("Build.Publish.NoPublishers").to_string(),
        (None, _) => t!("Build.Publish.NotConfigured").to_string(),
        (Some(_), None) => t!("Build.Publish.NoConfiguration").to_string(),
        (Some(publisher), Some(config)) => t!(
            "Build.Publish.Tooltip",
            configuration = config.name,
            publisher = publisher.label
        )
        .to_string(),
    };
    let label = selected.map_or_else(
        || t!("Build.Publish.Button").to_string(),
        |publisher| shorten(publisher.label),
    );
    let id = selected.map(|publisher| publisher.id);
    let publish = Button::new("publish-run")
        .map(|button| match selected {
            Some(publisher) => button.child(logo(publisher, 14.)),
            None => button.icon(IconName::Upload),
        })
        .label(label)
        .tooltip(tooltip)
        .disabled(busy || id.is_none() || config.is_none())
        .on_click(move |_, window, cx| {
            if let Some(id) = id {
                confirm_publish(id, window, cx);
            }
        });

    let picker = picker.clone();
    let choose = Popover::<PublisherPicker>::new("publisher-picker-popover")
        .anchor(gpui::Corner::TopRight)
        .trigger(
            Button::new("publish-choose")
                .ghost()
                .icon(IconName::ChevronDown)
                .tooltip(t!("Build.Publish.ChooseTooltip").to_string())
                .disabled(busy),
        )
        .content(move |_, cx| {
            refresh(cx);
            picker.clone()
        });

    h_flex()
        .gap_px()
        .items_center()
        .child(publish)
        .child(choose)
}

/// The dropdown: every enabled publisher, configured or not.
pub struct PublisherPicker {
    focus_handle: FocusHandle,
    _watches: Vec<Task<()>>,
}

impl EventEmitter<DismissEvent> for PublisherPicker {}

impl Focusable for PublisherPicker {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl PublisherPicker {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let resource = publishers();
        let redraw = cx.spawn(async move |this, cx| {
            let mut seen = resource.version();
            loop {
                let changed = resource.changed();
                if resource.version() == seen {
                    changed.await;
                }
                seen = resource.version();
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        let look = cx.spawn(async move |this, cx| {
            let mut seen = Seen::default();
            loop {
                let alive = this.update(cx, |_, cx| {
                    if seen.changed() {
                        refresh(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(LOOK_EVERY).await;
            }
        });
        Self {
            focus_handle: cx.focus_handle(),
            _watches: vec![redraw, look],
        }
    }

    fn choose(&mut self, id: &str, cx: &mut Context<Self>) {
        publishers().update(|publishers| {
            publishers.choose(id);
        });
        cx.emit(DismissEvent);
    }

    /// One publisher: its logo, name and where it goes, or greyed with what
    /// is missing. The settings button works either way.
    fn row(
        &self,
        state: &PublisherState,
        selected: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (bg, fg, muted) = (theme.background, theme.foreground, theme.muted_foreground);
        let (hover_bg, active_bg) = (theme.secondary, theme.list_active);
        let ready = state.ready();
        let is_selected = selected == Some(state.id);
        let id = state.id;
        let detail = match state.missing.as_slice() {
            [] => destination(state),
            [one] => one.clone(),
            [first, rest @ ..] => {
                t!("Build.Publish.AndMore", problem = first, count = rest.len()).to_string()
            }
        };

        let choice = h_flex()
            .id(SharedString::from(format!("publisher-{id}")))
            .flex_1()
            .min_w_0()
            .gap_3()
            .items_center()
            .child(logo(state, 18.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().text_color(fg).child(state.label))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(detail),
                    ),
            )
            .when(is_selected, |el| {
                el.child(
                    Icon::new(IconName::Check)
                        .size(tokens::ICON_BUTTON)
                        .text_color(fg),
                )
            });
        let choice = if ready {
            choice.cursor_pointer().on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| this.choose(id, cx)),
            )
        } else {
            choice.opacity(0.55)
        };

        let settings = state.clone();
        h_flex()
            .w_full()
            .px_3()
            .py(px(6.))
            .gap_2()
            .items_center()
            .bg(if is_selected { active_bg } else { bg })
            .when(ready, |el| el.hover(|s| s.bg(hover_bg)))
            .child(choice)
            .child(
                Button::new(SharedString::from(format!("publisher-settings-{id}")))
                    .ghost()
                    .small()
                    .icon(IconName::Settings)
                    .tooltip(t!("Build.Publish.Configure").to_string())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        configure(&settings, cx);
                        cx.emit(DismissEvent);
                    })),
            )
            .into_any_element()
    }
}

impl Render for PublisherPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = publishers().get();
        let selected = list.selected().map(|state| state.id);
        let theme = cx.theme();
        let (bg, border, muted) = (theme.background, theme.border, theme.muted_foreground);

        v_flex()
            .w(px(340.))
            .bg(bg)
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            .child(
                div()
                    .px_3()
                    .py(px(6.))
                    .border_b_1()
                    .border_color(border)
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child(t!("Build.Publish.Title").to_string()),
            )
            .child(
                v_flex()
                    .py_1()
                    .children(
                        list.list()
                            .iter()
                            .map(|state| self.row(state, selected, cx)),
                    )
                    .when(list.list().is_empty(), |el| {
                        el.child(
                            div()
                                .px_3()
                                .py_3()
                                .text_xs()
                                .text_color(muted)
                                .child(t!("Build.Publish.NoPublishers").to_string()),
                        )
                    }),
            )
    }
}
