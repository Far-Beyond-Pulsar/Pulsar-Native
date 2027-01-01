//! The files of a vendor's that a plugin needs: their license, whether the
//! user accepts it, and their download (`pulsar_project::external`).
//!
//! The license is shown whole, as the vendor publishes it, before anything
//! else of theirs is downloaded. Accepting takes two acts, the box and the
//! button, and the files come from the vendor's own address.

use std::io::Read as _;
use std::time::Duration;

use editor_task_queue::{TaskDescription, TaskDuration, TaskId};
use gpui::prelude::FluentBuilder;
use gpui::*;
use pulsar_plugins::{External, PluginDescriptor};
use pulsar_project::external::{ExternalStore, Fetch, State, HOST};
use ui::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex, v_flex, ActiveTheme as _, Disableable as _, StyledExt as _, TitleBar,
};

/// The files of a vendor's that a plugin needs, and how they stand here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VendorFiles {
    pub request: LicenseRequest,
    pub state: State,
}

impl VendorFiles {
    /// Those of `plugin`.
    pub fn of(plugin: &PluginDescriptor, store: &ExternalStore) -> Vec<Self> {
        let files = |external: &External| Self {
            request: LicenseRequest {
                plugin: plugin.id.clone(),
                plugin_name: plugin.name.clone(),
                external: external.clone(),
            },
            state: store.state(&plugin.id, external, HOST),
        };
        plugin.external.iter().map(files).collect()
    }
}

/// What the window is opened for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LicenseRequest {
    /// The plugin's id.
    pub plugin: String,
    pub plugin_name: String,
    pub external: External,
}

/// What a task tells the window.
enum News {
    License(Result<String, String>),
    Progress(u64, u64),
    Downloaded(Result<(), String>),
}

/// Tells the window that a task ended without saying, by a panic or by a
/// cancel while it was queued: disarmed when the task has said.
fn unanswered<T: 'static>(
    news: &smol::channel::Sender<News>,
    say: fn(Result<T, String>) -> News,
) -> editor_task_queue::OnDrop<impl FnOnce()> {
    let news = news.clone();
    editor_task_queue::OnDrop::new(move || {
        let _ = news.try_send(say(Err("The task did not finish. Try again.".into())));
    })
}

/// Where the window is.
#[derive(Clone, Debug, PartialEq)]
enum Step {
    ReadingLicense,
    /// The license's paragraphs are shown.
    Asking,
    Downloading(u64, u64),
    Done,
}

pub struct LicenseWindow {
    request: LicenseRequest,
    /// How the files stand; read again when a task ends.
    state: State,
    step: Step,
    /// The license's paragraphs, once here.
    license: Vec<SharedString>,
    paragraphs: ListState,
    scrollbar: ui::scroll::ScrollbarState,
    /// The user ticked the box.
    agreed: bool,
    error: Option<String>,
    task: Option<TaskId>,
    news: smol::channel::Sender<News>,
}

impl LicenseWindow {
    fn new(request: LicenseRequest, cx: &mut Context<Self>) -> Self {
        let (news, heard) = smol::channel::unbounded();
        cx.spawn(async move |this, cx| {
            while let Ok(news) = heard.recv().await {
                if this.update(cx, |this, cx| this.hear(news, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut this = Self {
            state: stands(&request),
            request,
            step: Step::ReadingLicense,
            license: Vec::new(),
            paragraphs: ListState::new(0, ListAlignment::Top, px(400.)),
            scrollbar: Default::default(),
            agreed: false,
            error: None,
            task: None,
            news,
        };
        this.read_license();
        this
    }

    fn read_license(&mut self) {
        self.step = Step::ReadingLicense;
        self.error = None;
        let (external, news) = (self.request.external.clone(), self.news.clone());
        self.task = Some(editor_task_queue::global().submit(
            TaskDescription::new(
                format!("Read the license of {}", external.name),
                "plugins",
                TaskDuration::Short,
            ),
            {
                let unsent = unanswered(&self.news, News::License);
                move |_| {
                    let read =
                        Web::new().and_then(|web| ExternalStore::user().license(&external, &web));
                    let result = read.as_ref().map(|_| ()).map_err(Clone::clone);
                    let _ = news.try_send(News::License(read));
                    unsent.disarm();
                    result
                }
            },
        ));
    }

    /// The user pressed the button under a license they agreed to.
    fn accept_and_download(&mut self, cx: &mut Context<Self>) {
        if !self.may_download() {
            return;
        }
        let store = ExternalStore::user();
        let (plugin, external) = (self.request.plugin.clone(), self.request.external.clone());
        if self.state == State::NeedsLicense {
            if let Err(error) = store.accept(&plugin, &external) {
                self.error = Some(error);
                return cx.notify();
            }
            self.state = stands(&self.request);
        }
        self.error = None;
        self.step = Step::Downloading(0, 0);
        let news = self.news.clone();
        self.task = Some(editor_task_queue::global().submit(
            TaskDescription::new(
                format!("Download {} {}", external.name, external.version),
                "plugins",
                TaskDuration::Long,
            ),
            {
                let unsent = unanswered(&self.news, News::Downloaded);
                move |ctx| {
                    let result = Web::new().and_then(|web| {
                        store.download(&plugin, &external, HOST, &web, &mut |got, of| {
                            ctx.report_progress(got as f32 / of.max(1) as f32, megabytes(got));
                            let _ = news.try_send(News::Progress(got, of));
                            !ctx.is_cancelled()
                        })
                    });
                    let _ = news.try_send(News::Downloaded(result.clone()));
                    unsent.disarm();
                    result
                }
            },
        ));
        cx.notify();
    }

    /// The license is on the screen, and accepted here or before.
    fn may_download(&self) -> bool {
        self.step == Step::Asking && (self.agreed || self.state != State::NeedsLicense)
    }

    fn hear(&mut self, news: News, cx: &mut Context<Self>) {
        match news {
            News::License(Ok(text)) => {
                self.license = paragraphs(&text);
                self.paragraphs.reset(self.license.len());
                self.step = match self.state {
                    State::Ready => Step::Done,
                    _ => Step::Asking,
                };
            }
            News::License(Err(error)) => self.error = Some(error),
            News::Progress(got, of) => self.step = Step::Downloading(got, of),
            News::Downloaded(Ok(())) => {
                self.state = stands(&self.request);
                self.step = Step::Done;
                // Its plugin can be built now.
                crate::load_project_plugins(cx);
                cx.refresh_windows();
            }
            News::Downloaded(Err(error)) => {
                self.state = stands(&self.request);
                self.step = Step::Asking;
                self.error = Some(error);
                cx.refresh_windows();
            }
        }
        cx.notify();
    }

    fn cancel(&mut self) {
        if let Some(task) = self.task.take() {
            editor_task_queue::global().cancel(task);
        }
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let to_download = match self.state {
            State::NeedsFiles(bytes) => bytes,
            _ => all_bytes(&self.request.external),
        };
        let accepted = self.state != State::NeedsLicense;
        h_flex()
            .w_full()
            .justify_end()
            .items_center()
            .gap_2()
            .map(|row| match &self.step {
                Step::ReadingLicense if self.error.is_some() => row.child(
                    Button::new("retry-license")
                        .primary()
                        .label("Try again")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.read_license();
                            cx.notify();
                        })),
                ),
                Step::ReadingLicense => row,
                Step::Asking => row
                    .child(
                        Button::new("decline")
                            .label(if accepted { "Close" } else { "I do not accept" })
                            .on_click(|_, window, _| window.remove_window()),
                    )
                    .child(
                        Button::new("accept")
                            .primary()
                            .disabled(!self.may_download())
                            .label(if accepted {
                                format!("Download {}", megabytes(to_download))
                            } else {
                                format!("Accept and download {}", megabytes(to_download))
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.accept_and_download(cx))),
                    ),
                Step::Downloading(got, of) => row
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "Downloading, {} of {}",
                                megabytes(*got),
                                megabytes(*of)
                            )),
                    )
                    .child(
                        Button::new("cancel-download")
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, _| this.cancel())),
                    ),
                Step::Done => row
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(cx.theme().success)
                            .child("Accepted and downloaded"),
                    )
                    .child(
                        Button::new("close-license")
                            .primary()
                            .label("Close")
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            })
    }
}

impl Render for LicenseWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let external = &self.request.external;
        let asks = self.step == Step::Asking && self.state == State::NeedsLicense;
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(TitleBar::new().child(format!("{} license", external.name)))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .gap_3()
                    .p_5()
                    .child(
                        div()
                            .text_lg()
                            .font_semibold()
                            .text_color(cx.theme().foreground)
                            .child(format!(
                                "{} needs {} {}",
                                self.request.plugin_name, external.name, external.version
                            )),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(disclaimer(external)),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .p_3()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .text_sm()
                            .text_color(cx.theme().foreground)
                            .when(self.license.is_empty() && self.error.is_none(), |this| {
                                this.child(format!("Reading {}…", license_url(external)))
                            })
                            .child(
                                list(
                                    self.paragraphs.clone(),
                                    cx.processor(|this, ix: usize, _window, _cx| {
                                        div()
                                            .w_full()
                                            .pb_2()
                                            .children(this.license.get(ix).cloned())
                                            .into_any_element()
                                    }),
                                )
                                .size_full(),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .right_0()
                                    .bottom_0()
                                    .w(px(12.))
                                    .child(ui::scroll::Scrollbar::vertical(
                                        &self.scrollbar,
                                        &self.paragraphs,
                                    )),
                            ),
                    )
                    .children(self.error.as_ref().map(|error| {
                        div()
                            .text_sm()
                            .text_color(cx.theme().danger)
                            .child(error.clone())
                    }))
                    .when(asks, |this| {
                        this.child(
                            Checkbox::new("agree")
                                .label(format!(
                                    "I am an adult, I have read {}'s license and I accept it",
                                    external.vendor
                                ))
                                .checked(self.agreed)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.agreed = *checked;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(self.render_actions(cx)),
            )
    }
}

#[window_manager::register_window]
impl window_manager::PulsarWindow for LicenseWindow {
    type Params = LicenseRequest;

    fn window_name() -> &'static str {
        "LicenseWindow"
    }

    fn window_options(_: &LicenseRequest) -> WindowOptions {
        window_manager::default_window_options(760.0, 720.0)
    }

    fn build(request: LicenseRequest, _: &mut Window, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self::new(request, cx))
    }
}

fn stands(request: &LicenseRequest) -> State {
    ExternalStore::user().state(&request.plugin, &request.external, HOST)
}

fn disclaimer(external: &External) -> String {
    format!(
        "{name} belongs to {vendor} and is not part of Pulsar. Pulsar is not affiliated with, \
         sponsored by or endorsed by {vendor}. The license below is between you and {vendor}. If \
         you accept it, the files {vendor} publishes on {host} are downloaded and kept on this computer.",
        name = external.name,
        vendor = external.vendor,
        host = external.host(),
    )
}

fn license_url(external: &External) -> String {
    external.url_of(&external.license)
}

/// The license whole, a list row a line so a long one scrolls well.
fn paragraphs(text: &str) -> Vec<SharedString> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .map(|line| SharedString::from(line.to_owned()))
        .collect()
}

fn all_bytes(external: &External) -> u64 {
    external.license.size + external.files_for(HOST).map(|file| file.size).sum::<u64>()
}

/// `bytes` as a person reads it.
pub fn megabytes(bytes: u64) -> String {
    match bytes as f64 / 1e6 {
        mb if mb < 0.1 => format!("{} KB", bytes.div_ceil(1000)),
        mb if mb < 10. => format!("{mb:.1} MB"),
        mb => format!("{mb:.0} MB"),
    }
}

/// Over https alone, redirects included.
struct Web(reqwest::blocking::Client);

impl Web {
    fn new() -> Result<Self, String> {
        reqwest::blocking::Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(20))
            .timeout(None)
            .user_agent("pulsar-editor")
            .build()
            .map(Self)
            .map_err(|error| error.to_string())
    }
}

impl Fetch for Web {
    fn get(
        &self,
        url: &str,
        limit: u64,
        progress: &mut dyn FnMut(u64) -> bool,
    ) -> Result<Vec<u8>, String> {
        let fail = |error: &dyn std::fmt::Display| format!("{url}: {error}");
        let mut response = self
            .0
            .get(url)
            .send()
            .and_then(|response| response.error_for_status())
            .map_err(|error| fail(&error))?;
        read_up_to(&mut response, limit, progress).map_err(|error| fail(&error))
    }
}

fn read_up_to(
    from: &mut dyn std::io::Read,
    limit: u64,
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    // One byte more than allowed tells a longer file from a whole one.
    let mut from = from.take(limit + 1);
    let mut part = vec![0; 256 * 1024];
    loop {
        let read = from.read(&mut part).map_err(|error| error.to_string())?;
        if read == 0 {
            return Ok(bytes);
        }
        bytes.extend_from_slice(&part[..read]);
        if bytes.len() as u64 > limit {
            return Err("it is larger than expected".into());
        }
        if !progress(bytes.len() as u64) {
            return Err("cancelled".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{megabytes, paragraphs, read_up_to};

    #[test]
    fn the_whole_license_is_shown() {
        let text = "\u{feff}LICENSE\r\n\r\n1. Terms.\nlast";
        assert_eq!(paragraphs(text), ["LICENSE", "", "1. Terms.", "last"]);
    }

    #[test]
    fn a_download_stops_when_told_or_when_too_long() {
        let sent = [7u8; 10];
        let read = |limit, go: bool| read_up_to(&mut &sent[..], limit, &mut |_| go);
        assert_eq!(read(10, true).unwrap(), sent);
        assert!(read(9, true).unwrap_err().contains("larger"));
        assert_eq!(read(10, false).unwrap_err(), "cancelled");
    }

    #[test]
    fn sizes_read_as_a_person_says_them() {
        assert_eq!(megabytes(26_620), "27 KB");
        assert_eq!(megabytes(2_340_000), "2.3 MB");
        assert_eq!(megabytes(58_956_912), "59 MB");
    }
}
