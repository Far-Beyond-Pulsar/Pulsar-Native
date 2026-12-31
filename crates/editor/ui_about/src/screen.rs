use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::credits::Credits;
use gpui::*;
use ui::{
    ActiveTheme, IconName, Root, TitleBar,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use ui_common::translate;

use crate::handlers;

static LOGO_PNG: &[u8] = include_bytes!("../../../../assets/images/logo_sqrkl.png");

fn decode_png(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let rgba = image::load_from_memory(bytes).ok()?.into_rgba8();
    let frame = image::Frame::new(rgba);
    Some(Arc::new(RenderImage::new(smallvec::smallvec![frame])))
}

pub struct AboutWindow {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) logo: Option<Arc<RenderImage>>,
    /// Whom the enabled plugins credit, once read.
    credits: Option<Credits>,
    /// The third-party licence notices of this install, once found. A build made from a checkout
    /// has none.
    pub(crate) notices: Option<PathBuf>,
}

/// The notices file a release ships (scripts/package-release.sh): beside the editor, or in a macOS
/// app's `Resources`.
fn find_notices(executable_dir: &Path) -> Option<PathBuf> {
    [
        executable_dir.to_path_buf(),
        executable_dir.join("../Resources"),
    ]
    .into_iter()
    .map(|folder| folder.join("THIRD-PARTY-NOTICES.txt"))
    .find(|path| engine_fs::virtual_fs::is_file(path))
}

impl AboutWindow {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            let credits = cx
                .background_executor()
                .spawn(async {
                    let project = engine_state::get_project_path().map(PathBuf::from);
                    Credits::read(project.as_deref())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.credits = Some(credits);
                cx.notify();
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let notices = cx
                .background_executor()
                .spawn(async {
                    let executable = std::env::current_exe().ok()?;
                    find_notices(executable.parent()?)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.notices = notices;
                cx.notify();
            });
        })
        .detach();
        Self {
            focus_handle: cx.focus_handle(),
            logo: decode_png(LOGO_PNG),
            credits: None,
            notices: None,
        }
    }
}

impl Focusable for AboutWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AboutWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();

        v_flex()
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(theme.background)
            .child(TitleBar::new().child(translate("Window.Title.AboutPulsar")))
            .child(
                div()
                    .id("about-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .items_center()
                    .p_8()
                    .child(
                        v_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_6()
                            .w_full()
                            .max_w(px(600.0))
                            .p_8()
                            .rounded_xl()
                            .bg(theme.sidebar.opacity(0.5))
                            .border_1()
                            .border_color(theme.border)
                            .shadow_2xl()
                            .child(crate::components::render_logo_section(&self.logo, theme))
                            .child(crate::components::render_title_version(theme))
                            .child(crate::components::render_divider(theme))
                            .child(crate::components::render_description(theme))
                            .child(crate::components::render_feature_cards(theme))
                            .children(
                                self.credits
                                    .as_ref()
                                    .filter(|credits| !credits.is_empty())
                                    .map(|credits| {
                                        crate::components::render_credits(credits, theme)
                                    }),
                            )
                            .child(crate::components::render_copyright(theme))
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_3()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Button::new("github-button")
                                            .label("View on GitHub")
                                            .icon(IconName::ExternalLink)
                                            .primary()
                                            .on_click(cx.listener(handlers::on_open_github)),
                                    )
                                    .child(
                                        Button::new("docs-button")
                                            .label("Documentation")
                                            .icon(IconName::BookOpen)
                                            .ghost()
                                            .on_click(cx.listener(handlers::on_open_docs)),
                                    ),
                            )
                            .children(self.notices.is_some().then(|| {
                                Button::new("licences-button")
                                    .label("Third-party licences")
                                    .ghost()
                                    .on_click(cx.listener(handlers::on_open_licences))
                            })),
                    ),
            )
    }
}

#[window_manager::register_window]
impl window_manager::PulsarWindow for AboutWindow {
    type Params = ();

    fn window_name() -> &'static str {
        "AboutWindow"
    }

    fn window_options(_: &()) -> gpui::WindowOptions {
        window_manager::default_window_options(500.0, 750.0)
    }

    fn build(_: (), window: &mut Window, cx: &mut App) -> gpui::Entity<Self> {
        cx.new(|cx| AboutWindow::new(window, cx))
    }
}

pub fn create_about_window(window: &mut Window, cx: &mut App) -> Entity<Root> {
    let about = cx.new(|cx| AboutWindow::new(window, cx));
    cx.new(|cx| Root::new(about.into(), window, cx))
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` (pulled in by `super::*`) exports a `test` macro that would shadow `#[test]`.
    use core::prelude::v1::test;

    #[test]
    fn bundled_logo_decodes() {
        assert!(decode_png(LOGO_PNG).is_some());
    }

    #[test]
    fn notices_are_found_only_when_the_install_has_them() {
        let folder = std::env::temp_dir().join("ui_about_no_notices_here");
        assert_eq!(find_notices(&folder), None);
    }

    #[test]
    fn invalid_image_bytes_yield_none() {
        assert!(decode_png(b"definitely not a png").is_none());
        assert!(decode_png(&[]).is_none());
    }
}
