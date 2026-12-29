//! The resource charts of a running game: its processor and memory use and the
//! device's, as the platform plugin reports them.

use std::collections::VecDeque;

use gpui::*;
use pulsar_platforms::GameSample;
use rust_i18n::t;
use ui::{ActiveTheme as _, StyledExt as _};

use super::{Point, chart_card, format_bytes, mib};
use crate::runner::game::GameResources;

/// A game that has run this long without a measurement is not being measured.
const FIRST_SAMPLE_WITHIN: std::time::Duration = std::time::Duration::from_secs(6);

/// The values `of` finds in `samples`, oldest first.
fn values<T>(samples: &[GameSample], of: impl Fn(&GameSample) -> Option<T>) -> Vec<T> {
    samples.iter().filter_map(of).collect()
}

/// One chart: `values` plotted by `height`, its latest (or, once the game has
/// ended, its highest) written by `text`. With none, it says why.
#[expect(clippy::too_many_arguments)]
fn chart<T: std::marker::Copy>(
    label: String,
    values: Vec<T>,
    height: impl Fn(T) -> f64,
    text: impl Fn(T) -> String,
    running: bool,
    missing: &str,
    color: Hsla,
    cx: &App,
) -> AnyElement {
    let series: VecDeque<Point> = values.iter().map(|value| Point(height(*value))).collect();
    let value = if running {
        values.last().map(|value| text(*value))
    } else {
        values
            .iter()
            .max_by(|a, b| height(**a).total_cmp(&height(**b)))
            .map(|value| t!("Build.Dashboard.Peak", value = text(*value)).to_string())
    };
    let note = series.is_empty().then(|| missing.to_owned());
    chart_card(
        label,
        value.unwrap_or_else(|| "—".to_owned()),
        &series,
        note,
        color,
        cx,
    )
    .into_any_element()
}

/// The charts of `game`, under the name of the device it runs on.
pub(super) fn charts(game: &GameResources, cx: &App) -> Vec<AnyElement> {
    let theme = cx.theme();
    let samples = game.samples();
    let running = game.running();
    let device = game.device.as_str();
    let missing = if running && samples.is_empty() && game.started.elapsed() < FIRST_SAMPLE_WITHIN {
        t!("Build.Dashboard.Game.Waiting").to_string()
    } else {
        t!("Build.Dashboard.Game.NotReported", device = device).to_string()
    };
    let heading = if running {
        t!("Build.Dashboard.Game.RunningOn", device = device)
    } else {
        t!("Build.Dashboard.Game.RanOn", device = device)
    };
    let percent = |value: f32| format!("{value:.0}%");
    let total = samples
        .iter()
        .rev()
        .find_map(|sample| sample.device_memory_total);
    vec![
        div()
            .text_xs()
            .font_semibold()
            .text_color(theme.foreground)
            .child(heading.to_string())
            .into_any_element(),
        chart(
            t!("Build.Dashboard.Game.Cpu").to_string(),
            values(&samples, |sample| sample.cpu),
            f64::from,
            percent,
            running,
            &missing,
            theme.info,
            cx,
        ),
        chart(
            t!("Build.Dashboard.Game.Memory").to_string(),
            values(&samples, |sample| sample.memory),
            mib,
            format_bytes,
            running,
            &missing,
            theme.success,
            cx,
        ),
        chart(
            t!("Build.Dashboard.Game.DeviceCpu").to_string(),
            values(&samples, |sample| sample.device_cpu),
            f64::from,
            percent,
            running,
            &missing,
            theme.warning,
            cx,
        ),
        chart(
            t!("Build.Dashboard.Game.DeviceMemory").to_string(),
            values(&samples, |sample| sample.device_memory_used),
            mib,
            |used| match total {
                Some(total) => format!("{} / {}", format_bytes(used), format_bytes(total)),
                None => format_bytes(used),
            },
            running,
            &missing,
            theme.danger,
            cx,
        ),
    ]
}
