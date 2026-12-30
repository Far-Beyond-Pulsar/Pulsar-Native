//! The toolbar's target-device control: a split control like the Build
//! button, showing the selected device and opening [`DevicePicker`] on either
//! half.
//!
//! The list is `pulsar_platforms`': this machine and every device the platform
//! plugins found,
//! rescanned each time the list is opened. A device is greyed out unless the
//! selected build configuration's platform checkboxes include one it runs;
//! choosing one makes building that configuration ship to it.

use engine_state::build_config::{
    BuildConfiguration, BuildConfigurations, build_configurations, ensure_loaded,
};
use engine_state::playback::{PlayPhase, PlaybackState};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, div, px,
};
use pulsar_platforms::{
    Blocker, ConnectedDevice, DeviceKind, Devices, Readiness, connected_devices,
};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::popover::Popover;
use ui::scroll::{Scrollbar, ScrollbarState};
use ui::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use ui_common::tokens;

use crate::button::shorten;
use crate::text::platform_label;

/// The icon for what a device is.
pub fn device_icon(kind: DeviceKind) -> IconName {
    match kind {
        DeviceKind::ThisDevice => IconName::Computer,
        DeviceKind::Android | DeviceKind::AndroidEmulator => IconName::Android,
        DeviceKind::Quest => IconName::VrTag,
        DeviceKind::IosDevice | DeviceKind::IosSimulator => IconName::AppleMac,
    }
}

/// What to call a device: this machine is localised, the rest keep the name
/// the phone or simulator reports.
pub fn device_name(device: &ConnectedDevice) -> String {
    if device.is_this_device() {
        t!("Build.Devices.ThisDevice").to_string()
    } else {
        device.name.clone()
    }
}

/// Render the target-device split control for the current state.
pub fn device_button(
    devices: &Devices,
    configs: &BuildConfigurations,
    state: &PlaybackState,
    picker: &Entity<DevicePicker>,
) -> impl IntoElement {
    let config = configs.selected();
    let device = devices.target_for(config);
    let busy = state.build_running || state.game_running || state.phase != PlayPhase::Stopped;

    let tooltip = match config {
        None => t!("Build.Devices.NoConfiguration").to_string(),
        Some(config) if device.is_this_device() => {
            t!("Build.Devices.RunHere", configuration = config.name).to_string()
        }
        Some(config) => t!(
            "Build.Devices.ShipTo",
            device = device_name(device),
            configuration = config.name
        )
        .to_string(),
    };

    let picker = picker.clone();
    let picker_for_target = picker.clone();
    let target = Popover::<DevicePicker>::new("device-picker-popover")
        .anchor(gpui::Corner::TopLeft)
        .trigger(
            Button::new("device-target")
                .icon(device_icon(device.kind))
                .label(shorten(&device_name(device)))
                .tooltip(tooltip)
                .disabled(busy),
        )
        .content(move |_, cx| {
            crate::devices::refresh(cx);
            picker_for_target.clone()
        });

    let choose = Popover::<DevicePicker>::new("device-picker-popover-chevron")
        .anchor(gpui::Corner::TopLeft)
        .trigger(
            Button::new("device-choose")
                .ghost()
                .icon(IconName::ChevronDown)
                .tooltip(t!("Build.Devices.ChooseTooltip").to_string())
                .disabled(busy),
        )
        .content(move |_, cx| {
            crate::devices::refresh(cx);
            picker.clone()
        });

    h_flex().gap_px().items_center().child(target).child(choose)
}

/// The dropdown: this machine, then every discovered device. Rows that cannot
/// take the selected configuration's build are greyed out, say why, and
/// cannot be chosen.
pub struct DevicePicker {
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    scroll_state: ScrollbarState,
    _watches: Vec<Task<()>>,
}

impl EventEmitter<DismissEvent> for DevicePicker {}

impl Focusable for DevicePicker {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// A task that calls `cx.notify()` on the picker each time `resource` changes.
fn watch<T>(resource: engine_state::ResourceHandle<T>, cx: &mut Context<DevicePicker>) -> Task<()>
where
    T: Send + Sync + 'static,
{
    cx.spawn(async move |this, cx| {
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
    })
}

impl DevicePicker {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        ensure_loaded();
        crate::devices::refresh(cx);

        let watches = vec![
            watch(connected_devices(), cx),
            watch(build_configurations(), cx),
        ];

        Self {
            focus_handle: cx.focus_handle(),
            scroll_handle: ScrollHandle::new(),
            scroll_state: ScrollbarState::default(),
            _watches: watches,
        }
    }

    fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        connected_devices().update(|devices| devices.select(id));
        cx.emit(DismissEvent);
    }
}

impl DevicePicker {
    /// The list's heading: what it is, whether it is scanning, and a rescan.
    fn header(&self, devices: &Devices, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        h_flex()
            .px_3()
            .py(px(6.))
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .flex_1()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child(t!("Build.Devices.Title").to_string()),
            )
            .when(devices.is_scanning(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(t!("Build.Devices.Scanning").to_string()),
                )
            })
            .child(
                Button::new("device-refresh")
                    .ghost()
                    .small()
                    .icon(IconName::Refresh)
                    .tooltip(t!("Build.Devices.Refresh").to_string())
                    .on_click(cx.listener(|_, _, _, cx| crate::devices::refresh(cx))),
            )
    }

    /// One device: its icon, name and detail, greyed and unexplained when the
    /// configuration cannot target it.
    fn row(
        &self,
        device: &ConnectedDevice,
        config: Option<&BuildConfiguration>,
        selected: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (bg, fg, muted) = (theme.background, theme.foreground, theme.muted_foreground);
        let (hover_bg, active_bg) = (theme.secondary, theme.list_active);

        let blocker = device.blocker(config);
        let compatible = blocker.is_none();
        let is_selected = device.id == selected && compatible;
        let id = device.id.clone();
        let name = device_name(device);
        let detail = match blocker {
            None => device.detail.clone(),
            Some(blocker) => reason(blocker, config.is_some()),
        };
        let row = h_flex()
            .id(SharedString::from(format!("device-{}", device.id)))
            .w_full()
            .px_3()
            .py(px(6.))
            .gap_3()
            .items_center()
            .bg(if is_selected { active_bg } else { bg })
            .child(
                Icon::new(device_icon(device.kind))
                    .size(tokens::ICON_BAR)
                    .text_color(muted),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(name),
                    )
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
        if compatible {
            row.cursor_pointer()
                .hover(|s| s.bg(hover_bg))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| this.select(&id, cx)),
                )
                .into_any_element()
        } else {
            row.opacity(0.55).into_any_element()
        }
    }

    /// What selecting a device means for the next build.
    fn footnote(
        &self,
        config: Option<&BuildConfiguration>,
        local: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        div()
            .border_t_1()
            .border_color(border)
            .px_3()
            .py_2()
            .text_xs()
            .text_color(muted)
            .child(match config {
                Some(config) if local => {
                    t!("Build.Devices.RunHere", configuration = config.name).to_string()
                }
                Some(config) => {
                    t!("Build.Devices.ShipsAfter", configuration = config.name).to_string()
                }
                None => t!("Build.Devices.PickConfiguration").to_string(),
            })
    }
}

impl Render for DevicePicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let devices = connected_devices().get();
        let configs = build_configurations().get();
        let config: Option<BuildConfiguration> = configs.selected().cloned();
        let selected = devices.target_for(config.as_ref()).id.clone();

        let rows: Vec<ConnectedDevice> = devices.devices().to_vec();
        let empty = rows.len() <= 1;
        let local = devices.target_for(config.as_ref()).is_this_device();
        let bg = cx.theme().background;
        let danger = cx.theme().danger;

        v_flex()
            .w(px(340.))
            .bg(bg)
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            .child(self.header(&devices, cx))
            .children(devices.problems().map(|problem| {
                div()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(danger)
                    .child(t!("Build.Devices.Error", error = problem).to_string())
            }))
            // The list
            .child(
                div()
                    .id("device-picker-list")
                    .relative()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("device-picker-scroll")
                            .max_h(px(320.))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll_handle)
                            .py_1()
                            .children(
                                rows.iter()
                                    .map(|device| self.row(device, config.as_ref(), &selected, cx)),
                            )
                            .when(empty, |el| {
                                let (fg, muted) =
                                    (cx.theme().foreground, cx.theme().muted_foreground);
                                el.child(
                                    v_flex()
                                        .gap_1()
                                        .px_4()
                                        .py_3()
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(fg)
                                                .child(t!("Build.Devices.Empty").to_string()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(muted)
                                                .child(t!("Build.Devices.EmptyHint").to_string()),
                                        ),
                                )
                            }),
                    )
                    .child(Scrollbar::vertical(&self.scroll_state, &self.scroll_handle)),
            )
            .child(self.footnote(config.as_ref(), local, cx))
    }
}

/// Why a row cannot be chosen. Without a configuration there is no platform
/// to ask for.
fn reason(blocker: Blocker, configured: bool) -> String {
    match blocker {
        Blocker::NotReady(Readiness::Unauthorized) => t!("Build.Devices.Unauthorized"),
        Blocker::NotReady(Readiness::NeedsMac) => t!("Build.Devices.NeedsMac"),
        Blocker::NotReady(Readiness::Offline | Readiness::Ready) => t!("Build.Devices.Offline"),
        _ if !configured => t!("Build.Devices.PickConfiguration"),
        Blocker::UnknownPlatform => t!("Build.Devices.NotTargetedUnknown"),
        Blocker::PlatformNotChecked(platform) => t!(
            "Build.Devices.NotTargetedPlatform",
            platform = platform_label(platform)
        ),
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use engine_state::build_config::{TargetPlatform, build_configurations};
    use gpui::{
        AppContext as _, Bounds, TestAppContext, VisualTestContext, WindowBounds, WindowOptions,
        point, px, size,
    };
    use pulsar_platforms::{ConnectedDevice, DeviceKind, Readiness, Scan, connected_devices};

    use super::DevicePicker;

    fn device(
        name: &str,
        kind: DeviceKind,
        platform: TargetPlatform,
        readiness: Readiness,
    ) -> ConnectedDevice {
        ConnectedDevice {
            id: name.to_owned(),
            name: name.to_owned(),
            kind,
            platforms: vec![platform],
            serial: Some(name.to_owned()),
            detail: platform.label().to_owned(),
            readiness,
        }
    }

    /// Saves a PNG of the device list under a configuration that builds for
    /// Android ARM64, when `PULSAR_BUILD_SHOTS` names a folder and a GPU
    /// adapter is available: the phone is open, everything else is greyed and
    /// says why.
    #[test]
    fn device_list_screenshot() {
        let Some(dir) = std::env::var_os("PULSAR_BUILD_SHOTS").map(std::path::PathBuf::from) else {
            return;
        };
        if engine_state::EngineContext::global().is_none() {
            engine_state::EngineContext::new().set_global();
        }
        let project = tempfile::tempdir().unwrap();
        engine_state::set_project_path(project.path().to_string_lossy().into_owned());
        engine_state::build_config::ensure_loaded();
        build_configurations().update(|configs| {
            let id = configs.add_new();
            configs.edit(&id, |config| {
                config.name = "Android".into();
                config.platforms = vec![TargetPlatform::AndroidAarch64];
            });
            configs.select(&id);
        });
        // A scan marked as running keeps the picker from starting a real one.
        connected_devices().update(|devices| {
            devices.add(Scan {
                source: "test",
                found: Ok(vec![
                    device(
                        "Galaxy phone",
                        DeviceKind::Android,
                        TargetPlatform::AndroidAarch64,
                        Readiness::Ready,
                    ),
                    device(
                        "Locked tablet",
                        DeviceKind::Android,
                        TargetPlatform::AndroidAarch64,
                        Readiness::Unauthorized,
                    ),
                    device(
                        "x64 emulator",
                        DeviceKind::AndroidEmulator,
                        TargetPlatform::AndroidX86_64,
                        Readiness::Ready,
                    ),
                    device(
                        "iPhone",
                        DeviceKind::IosDevice,
                        TargetPlatform::IosAarch64,
                        Readiness::NeedsMac,
                    ),
                ]),
            });
            devices.select("Galaxy phone");
            devices.begin_scan(&["test"]);
        });

        let mut cx = TestAppContext::with_real_text_system();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        let window = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(340.), px(420.)),
                ))),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                let picker = cx.new(|cx| DevicePicker::new(window, cx));
                cx.new(|cx| ui::Root::new(picker.into(), window, cx))
            })
            .expect("window")
        });
        let handle: gpui::AnyWindowHandle = window.into();
        let headless = gpui::headless::HeadlessWindow::attach(handle, &mut cx).expect("GPU");
        VisualTestContext::from_window(handle, &cx).run_until_parked();
        for _ in 0..3 {
            headless.draw(&mut cx, true);
        }
        let _ = headless.settle(&mut cx);
        let (width, height) = headless.size();
        engine_fs::virtual_fs::create_dir_all(&dir).unwrap();
        image::RgbaImage::from_raw(width, height, headless.presented())
            .expect("frame size")
            .save(dir.join("devices.png"))
            .unwrap();
    }
}
