//! Following what the game asks of its window
//! ([`GameControl::set_window`](crate::game_control::GameControl::set_window)
//! and its neighbours), and telling it what it can ask for.

use std::cmp::Reverse;
use std::time::Duration;

use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event_loop::ActiveEventLoop;
use winit::monitor::{MonitorHandle, VideoModeHandle};
use winit::window::{Fullscreen, Window};

use super::gpu_work::GpuWork;
use super::{cap_interval, GameWindow, PulsarApp, BACKGROUND_FRAME};
use crate::game_control::{Display, WindowMode, WindowRequest, WindowState};

impl PulsarApp {
    /// The game's vsync and HDR choices for every window, and the first one's
    /// place, size and display.
    pub(super) fn follow_window_options(&mut self, event_loop: &ActiveEventLoop) {
        let vsync = self.control.vsync();
        let hdr = self.control.hdr().unwrap_or(self.project_hdr);
        let work = GpuWork::new(self.gpu.loss(), &self.scene_store);
        for window in self.windows.values_mut() {
            work.run(|| {
                if let Some(on) = vsync {
                    window.follow_vsync(on);
                }
                window.follow_display(self.gpu.adapter(), hdr);
            });
        }
        let Some(window) = self.primary() else {
            return;
        };
        self.control.set_focus(window.window.has_focus());
        self.control.set_window_state(window.state());
        if let Some(request) = self.control.take_window_request() {
            place_window(&window.window, &request);
            self.control.set_displays(displays(event_loop));
            self.note_display();
        } else if self.control.window_display().is_empty() {
            self.note_display();
        }
    }

    /// Tell the game which display its first window is on.
    pub(super) fn note_display(&self) {
        let monitor = self
            .primary()
            .and_then(|window| window.window.current_monitor());
        if let Some(name) = monitor.and_then(|monitor| monitor.name()) {
            self.control.set_window_display(name);
        }
    }

    fn primary(&self) -> Option<&GameWindow> {
        self.windows.get(&self.primary_window?)
    }

    /// The least time between two frames of a window without focus, if it is
    /// held back: one of several game copies, or a cap the game set (which a
    /// profiler recording lifts as it does the other).
    pub(super) fn unfocused_interval(&self) -> Option<Duration> {
        let copies = self.throttle_background.then_some(BACKGROUND_FRAME);
        let cap = (!profiling::uncap_frame_rate())
            .then(|| cap_interval(self.control.unfocused_frame_rate_cap()))
            .flatten();
        copies.max(cap)
    }
}

impl GameWindow {
    /// What the game's options menu shows.
    fn state(&self) -> WindowState {
        let mode = match self.window.fullscreen() {
            None => WindowMode::Windowed,
            Some(Fullscreen::Borderless(_)) => WindowMode::Borderless,
            Some(Fullscreen::Exclusive(_)) => WindowMode::Exclusive,
        };
        WindowState {
            mode,
            size: self.window.inner_size().into(),
            vsync: matches!(
                self.surface_config.present_mode,
                wgpu::PresentMode::Fifo
                    | wgpu::PresentMode::FifoRelaxed
                    | wgpu::PresentMode::AutoVsync
            ),
            hdr: self.output.is_hdr(),
            hdr_available: self.output.is_available(),
        }
    }

    /// Wait for the display's refresh, or show frames with the least delay the
    /// surface offers.
    fn follow_vsync(&mut self, on: bool) {
        if self.vsync.replace(on) == Some(on) {
            return;
        }
        self.surface_config.present_mode = if on {
            wgpu::PresentMode::Fifo
        } else {
            wgpu::PresentMode::AutoNoVsync
        };
        if let Some(surface) = &self.surface {
            surface.configure(&self.device, &self.surface_config);
        }
        tracing::info!(vsync = on, "Vsync set by the game");
    }
}

/// The machine's displays, for the game's options menu.
pub(super) fn displays(event_loop: &ActiveEventLoop) -> Vec<Display> {
    let primary = event_loop.primary_monitor();
    event_loop
        .available_monitors()
        .map(|monitor| Display {
            name: monitor.name().unwrap_or_default(),
            size: monitor.size().into(),
            refresh_millihertz: monitor.refresh_rate_millihertz().unwrap_or(0),
            primary: primary.as_ref() == Some(&monitor),
            sizes: distinct_sizes(monitor.video_modes().map(|mode| mode.size().into())),
        })
        .collect()
}

/// Each size once, the smallest first.
fn distinct_sizes(sizes: impl Iterator<Item = [u32; 2]>) -> Vec<[u32; 2]> {
    let mut sizes: Vec<_> = sizes.collect();
    sizes.sort_unstable();
    sizes.dedup();
    sizes
}

/// Stand `window` as the game asks.
fn place_window(window: &Window, request: &WindowRequest) {
    let named = window
        .available_monitors()
        .find(|monitor| monitor.name().as_deref() == Some(request.display.as_str()));
    let Some(monitor) = named.or_else(|| window.current_monitor()) else {
        tracing::warn!(?request, "No display for the window: it stays as it is");
        return;
    };
    match request.mode {
        WindowMode::Borderless => {
            window.set_fullscreen(Some(Fullscreen::Borderless(Some(monitor))));
        }
        WindowMode::Exclusive => {
            let fullscreen = nearest_video_mode(&monitor, request.size)
                .map_or(Fullscreen::Borderless(Some(monitor)), Fullscreen::Exclusive);
            window.set_fullscreen(Some(fullscreen));
        }
        WindowMode::Windowed => stand_in_the_middle(window, &monitor, request.size),
    }
    tracing::info!(?request, "Window placed");
}

/// An ordinary window with a picture of `size`, in the middle of `monitor`.
fn stand_in_the_middle(window: &Window, monitor: &MonitorHandle, size: [u32; 2]) {
    window.set_fullscreen(None);
    window.set_maximized(false);
    let size = size.map(|side| side.max(1));
    let (inner, outer) = (window.inner_size(), window.outer_size());
    let framed = [
        size[0].saturating_add(outer.width.saturating_sub(inner.width)),
        size[1].saturating_add(outer.height.saturating_sub(inner.height)),
    ];
    // The size it got at once, if it did, is told by a resize event too.
    let _ = window.request_inner_size(PhysicalSize::<u32>::from(size));
    let position = centred(monitor.position().into(), monitor.size().into(), framed);
    window.set_outer_position(PhysicalPosition::<i32>::from(position));
}

/// Where the corner of a window of `size` goes to be in the middle of the
/// display at `origin`; its title bar is never above the display's top.
fn centred(origin: [i32; 2], display: [u32; 2], size: [u32; 2]) -> [i32; 2] {
    let aside = |axis: usize| (i64::from(display[axis]) - i64::from(size[axis])) as i32 / 2;
    [origin[0] + aside(0), origin[1] + aside(1).max(0)]
}

/// The video mode of `monitor` nearest to `size`.
fn nearest_video_mode(monitor: &MonitorHandle, size: [u32; 2]) -> Option<VideoModeHandle> {
    monitor.video_modes().min_by_key(|mode| {
        mode_rank(
            size,
            mode.size().into(),
            mode.refresh_rate_millihertz(),
            mode.bit_depth(),
        )
    })
}

/// Orders video modes for a picture of `wanted`, the best first: the least
/// difference in pixels, then the fastest refresh, then the most colours.
fn mode_rank(
    wanted: [u32; 2],
    size: [u32; 2],
    refresh_millihertz: u32,
    bits: u16,
) -> (u32, Reverse<(u32, u16)>) {
    let off = size[0]
        .abs_diff(wanted[0])
        .saturating_add(size[1].abs_diff(wanted[1]));
    (off, Reverse((refresh_millihertz, bits)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exclusive_window_takes_the_nearest_mode_and_its_fastest_refresh() {
        let modes = [
            ([1280, 720], 60_000, 32),
            ([1920, 1080], 60_000, 32),
            ([1920, 1080], 144_000, 16),
            ([1920, 1080], 144_000, 32),
            ([2560, 1440], 60_000, 32),
        ];
        let nearest = |wanted| {
            (0..modes.len()).min_by_key(|&at| {
                let (size, refresh, bits) = modes[at];
                mode_rank(wanted, size, refresh, bits)
            })
        };
        assert_eq!(nearest([1920, 1080]), Some(3));
        assert_eq!(nearest([1900, 1000]), Some(3));
        assert_eq!(nearest([9000, 9000]), Some(4));
    }

    #[test]
    fn a_window_stands_in_the_middle_with_its_title_bar_on_the_display() {
        let display = [1920, 1080];
        assert_eq!(centred([0, 0], display, [1280, 720]), [320, 180]);
        // A display left of the first one.
        assert_eq!(centred([-1920, 0], display, [1280, 720]), [-1600, 180]);
        assert_eq!(centred([0, 0], display, [2560, 1440]), [-320, 0]);
    }

    #[test]
    fn a_display_names_each_size_once_and_the_smallest_first() {
        let modes = [[1920, 1080], [1280, 720], [1920, 1080]];
        assert_eq!(
            distinct_sizes(modes.into_iter()),
            [[1280, 720], [1920, 1080]]
        );
    }
}
