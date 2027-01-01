//! The sessions recorded in this project, to reopen.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::*;
use rust_i18n::t;
use ui::button::Button;
use ui::{h_flex, v_flex, ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _};
use ui_common::chrome;
use ui_common::menu::OpenEditorSettingsPage;
use ui_common::tokens;

use super::NebulaWindow;
use crate::view::time::bytes;

/// How long ago a Unix time was.
fn ago(seconds: Option<u64>) -> String {
    let Some(secs) = seconds
        .map(|s| UNIX_EPOCH + Duration::from_secs(s))
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .map(|d| d.as_secs())
    else {
        return "—".into();
    };
    match secs {
        0..=59 => t!("Nebula.JustNow").to_string(),
        60..=3599 => t!("Nebula.MinutesAgo", n => secs / 60).to_string(),
        3600..=86_399 => t!("Nebula.HoursAgo", n => secs / 3600).to_string(),
        _ => t!("Nebula.DaysAgo", n => secs / 86_400).to_string(),
    }
}

impl NebulaWindow {
    /// The way to the cluster, when one is configured.
    fn cluster_button(&self, _cx: &mut Context<Self>) -> Option<Button> {
        #[cfg(feature = "cluster")]
        if pulsar_nebula::cluster_available() {
            return Some(
                Button::new("nebula-connect")
                    .icon(IconName::Server)
                    .label("Connect to Cluster")
                    .small()
                    .outline()
                    .on_click(_cx.listener(|this, _, _, cx| this.show_cluster(cx))),
            );
        }
        None
    }

    /// Why there is no way to a cluster, if that needs saying: what to set up
    /// and where, or that this editor cannot use the cluster that is set up.
    fn cluster_notice(cx: &mut Context<Self>) -> Option<Div> {
        use pulsar_settings::editor::nebula as settings;
        let configured = pulsar_nebula::cluster_config().is_some();
        if !cfg!(feature = "cluster") {
            return configured.then(|| {
                chrome::message(
                    chrome::Severity::Warning,
                    "A build cluster is set up, but this editor was built without \
                     cluster support, so builds run on this machine.",
                    cx,
                )
            });
        }
        (!configured).then(|| {
            chrome::message(
                chrome::Severity::Info,
                format!(
                    "To use a build cluster, enter the coordinators and the submit key in \
                     Editor Settings > {}.",
                    settings::PAGE
                ),
                cx,
            )
            .child(
                Button::new("nebula-cluster-settings")
                    .icon(IconName::Settings)
                    .label("Open Settings")
                    .small()
                    .outline()
                    .on_click(|_, _, cx| {
                        cx.dispatch_action(&OpenEditorSettingsPage {
                            page: settings::PAGE.to_owned(),
                        });
                    }),
            )
        })
    }

    pub(super) fn start_screen(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border, hover) = (theme.muted_foreground, theme.border, theme.list_hover);
        let toolbar = chrome::toolbar(cx)
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .child(t!("Nebula.SectionRecent").to_string()),
            )
            .children(self.cluster_button(cx))
            .child(
                Button::new("nebula-open-session")
                    .icon(IconName::FolderOpen)
                    .label(t!("Nebula.OpenSession").to_string())
                    .small()
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| this.open_picker(cx))),
            );
        let body = if self.saved.is_empty() {
            chrome::empty_state(
                IconName::Server,
                t!("Nebula.NoRecentSessions").to_string(),
                "A session is recorded when this editor first builds something.",
                cx,
            )
            .into_any_element()
        } else {
            let rows = self.saved.iter().enumerate().map(|(i, saved)| {
                let path = saved.path.clone();
                h_flex()
                    .id(("nebula-session-row", i))
                    .w_full()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_recording(path.clone(), cx);
                    }))
                    .child(
                        Icon::new(IconName::Server)
                            .size(tokens::ICON_ROW)
                            .text_color(muted),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .child(NebulaWindow::file_name(&saved.path)),
                    )
                    .child(div().text_xs().text_color(muted).child(bytes(saved.bytes)))
                    .child(
                        div()
                            .w_24()
                            .text_xs()
                            .text_color(muted)
                            .child(ago(saved.modified)),
                    )
            });
            let list = v_flex().w_full().children(rows);
            div()
                .id("nebula-sessions")
                .size_full()
                .child(
                    v_flex()
                        .size_full()
                        .child(list)
                        .scrollable(ui::scroll::ScrollbarAxis::Vertical),
                )
                .into_any_element()
        };
        v_flex()
            .size_full()
            .child(toolbar)
            .children(Self::cluster_notice(cx))
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}
