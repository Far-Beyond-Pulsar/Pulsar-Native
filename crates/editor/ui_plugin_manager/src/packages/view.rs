//! The window's part for packages: its buttons, the add form, the review,
//! progress, and a package's details. Every text is in `locales/`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use ui_common::tokens;

use gpui::prelude::FluentBuilder;
use gpui::*;
use package_manager::{AddRequest, Category, Incoming, Listing, Overview, Peek, Plan};
use pulsar_project::local_plugins::TrustStore;
use pulsar_project::package_plugins::Review;
use rust_i18n::t;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState, TextInput},
    v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
};
use ui_common::in_task::InTask as _;

use super::ops::{self, News, Running};
use super::state::{
    size, Activity, Failure, FailureKind, Job, Notice, Preview, Session, VersionsOf,
};
use super::CodeState;
use crate::components::render_external;
use crate::model::{Entry, PackageRow, PackageState};
use crate::screen::PluginManagerWindow;
use page::{peek_entry, PackagePage};

mod page;
use editor_task_queue::{TaskDescription, TaskDuration};

/// The most files of one package the review lists.
const FILES_SHOWN: usize = 200;

/// The most packages of the registry shown at once; typing finds the others.
const LISTED_SHOWN: usize = 100;

/// What the window holds for packages.
pub(crate) struct Packages {
    project: Option<PathBuf>,
    /// As last read, in a task.
    pub(crate) overview: Overview,
    /// The packages with plugins, read with the overview.
    code: BTreeMap<String, CodeState>,
    /// The package whose code to review once the change is written.
    review_next: Option<String>,
    /// Why they could not be read.
    unreadable: Option<String>,
    /// The [`super::revision`] the overview is from.
    loaded: Option<u64>,
    loading: Option<Task<()>>,
    pub(crate) session: Session<Box<Plan>>,
    running: Option<Running>,
    /// The add form is open.
    adding: bool,
    address: Entity<InputState>,
    version: Entity<InputState>,
    commit: Entity<InputState>,
    folder: Entity<InputState>,
    id: Entity<InputState>,
    /// The page whose Versions tab is open.
    versions_tab: Option<VersionsOf>,
    /// The version to move a package to, chosen on its Versions tab.
    new_version: Entity<InputState>,
    /// The person asked for the engine plugins of the review to be turned on.
    turn_on: bool,
    /// The sample to copy, as (package, path), until confirmed.
    sample: Option<(String, String)>,
    /// The packages of the registry are shown.
    browsing: bool,
    /// What to find among them.
    find: Entity<InputState>,
    /// Only the listed packages of this category are shown.
    category: Option<Category>,
    _find_changed: Subscription,
    /// The new-package form is open.
    making: bool,
    /// The id typed there.
    local_id: Entity<InputState>,
    /// The package to copy into the project, until confirmed.
    edit: Option<String>,
    /// What `plugins/` shows is not what the two files name.
    stale: bool,
    /// Looks at the two files for changes made outside the window.
    watch: Option<Task<()>>,
}

impl Packages {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<PluginManagerWindow>) -> Self {
        let mut input = |placeholder: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let find = input("");
        let find_changed = cx.subscribe(&find, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let mut input = |placeholder: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        Self {
            project: None,
            overview: Overview::default(),
            code: BTreeMap::new(),
            review_next: None,
            unreadable: None,
            loaded: None,
            loading: None,
            session: Session::default(),
            running: None,
            adding: false,
            address: input("owner/repository"),
            version: input("1.0.0"),
            commit: input(""),
            folder: input(""),
            id: input(""),
            versions_tab: None,
            new_version: input("2.0.0"),
            turn_on: false,
            sample: None,
            browsing: false,
            find,
            category: None,
            _find_changed: find_changed,
            making: false,
            local_id: input("studio.name"),
            edit: None,
            stale: false,
            watch: None,
        }
    }
}

impl Packages {
    /// A project is open, and no package is being looked at or changed.
    pub(crate) fn ready_to_add(&self) -> bool {
        self.project.is_some() && !self.adding && self.session.is_idle()
    }
}

/// Why packages cannot be changed right now.
pub(super) fn blocked() -> Option<FailureKind> {
    let playback = engine_state::playback::playback().get();
    if playback.build_running {
        Some(FailureKind::Building)
    } else if playback.game_running || !playback.is_stopped() {
        Some(FailureKind::Playing)
    } else {
        None
    }
}

fn title_of(job: &Job) -> String {
    match job {
        Job::Add => t!("Packages.Progress.Add"),
        Job::Remove(id) => t!("Packages.Progress.Remove", id = id),
        Job::Update(_) => t!("Packages.Progress.Update"),
        Job::Restore => t!("Packages.Progress.Restore"),
        Job::CheckUpdates => t!("Packages.Progress.Check"),
        Job::ChangeVersion(id) => t!("Packages.Progress.ChangeVersion", id = id),
        Job::CopySample(id) => t!("Packages.Progress.CopySample", id = id),
        Job::New(id) => t!("Packages.Progress.New", id = id),
        Job::EditInProject(id) => t!("Packages.Progress.Edit", id = id),
        Job::ReturnToPublished(id) => t!("Packages.Progress.Return", id = id),
        Job::Browse { .. } => t!("Packages.Progress.Browse"),
        Job::Look => t!("Packages.Progress.Look"),
        Job::ReviewCode(id) => t!("Packages.Progress.ReviewCode", id = id),
        Job::AllowCode(id) => t!("Packages.Progress.AllowCode", id = id),
        Job::TakeBackCode(id) => t!("Packages.Progress.TakeBackCode", id = id),
        Job::Versions(of) => t!("Packages.Progress.Versions", id = of.id),
    }
    .into_owned()
}

pub(super) fn headline(kind: FailureKind) -> String {
    match kind {
        FailureKind::Refused => t!("Packages.Error.Refused"),
        FailureKind::Fetch => t!("Packages.Error.Fetch"),
        FailureKind::Offline => t!("Packages.Error.Offline"),
        FailureKind::Disk => t!("Packages.Error.Disk"),
        FailureKind::Disagree => t!("Packages.Error.Disagree"),
        FailureKind::Playing => t!("Packages.Error.Blocked.Playing"),
        FailureKind::Building => t!("Packages.Error.Blocked.Building"),
        FailureKind::Stopped => t!("Packages.Error.Stopped"),
    }
    .into_owned()
}

impl PluginManagerWindow {
    /// Read the packages again when the project or they changed, and do what
    /// the notice's button asked for. Called each draw; cheap otherwise.
    pub(crate) fn sync_packages(&mut self, cx: &mut Context<Self>) {
        let project = engine_state::get_project_path().map(PathBuf::from);
        if project != self.packages.project {
            if let Some(running) = self.packages.running.take() {
                running.cancel();
            }
            self.packages.project = project;
            self.packages.session.reset();
            self.packages.overview = Overview::default();
            self.packages.code.clear();
            self.packages.review_next = None;
            self.packages.unreadable = None;
            self.packages.adding = false;
            self.packages.loaded = None;
            self.packages.sample = None;
            self.packages.versions_tab = None;
            self.packages.making = false;
            self.packages.browsing = false;
            self.packages.edit = None;
            self.packages.stale = false;
            self.packages.watch = self.packages.project.clone().map(|p| Self::watch(p, cx));
        }
        if self.packages.loaded != Some(super::revision()) {
            self.read_packages(cx);
        }
        if super::take_restore_request() {
            self.start_package_job(Job::Restore, cx);
        }
    }

    /// Notice a pull, a branch switch or an edit of the project's two files, a
    /// build that generated the game, and a permission given elsewhere.
    /// Nothing is remounted or fetched: the packages are only read again. Ends
    /// with the window, or when replaced for another project.
    fn watch(project: PathBuf, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut seen: Option<super::Written> = None;
            loop {
                let path = project.clone();
                let now = cx
                    .background_executor()
                    .spawn(async move { super::written(&path, &TrustStore::user()) })
                    .await;
                if seen.replace(now).is_some_and(|before| before != now) {
                    super::changed();
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                if this.upgrade().is_none() {
                    return;
                }
            }
        })
    }

    fn read_packages(&mut self, cx: &mut Context<Self>) {
        self.packages.loaded = Some(super::revision());
        let Some(project) = self.packages.project.clone() else {
            return;
        };
        self.packages.loading = Some(cx.in_task(
            TaskDescription::new(t!("Packages.Task.Status"), "packages", TaskDuration::Short),
            move |_| {
                let cache = package_manager::user_cache_dir();
                let stale = package_manager::shown_is_stale(&cache, &project).unwrap_or(false);
                package_manager::overview(&cache, &project)
                    .map(|overview| (overview, stale, super::code_of(&project)))
                    .map_err(|error| error.to_string())
            },
            |this, read, cx| {
                match read {
                    Ok((overview, stale, code)) => {
                        this.packages.code = code;
                        this.packages.stale = stale;
                        this.packages.overview = overview;
                        this.packages.unreadable = None;
                    }
                    Err(why) => {
                        this.packages.overview = Overview::default();
                        this.packages.code.clear();
                        this.packages.unreadable = Some(why);
                    }
                }
                this.reload(cx);
                cx.notify();
            },
        ));
    }

    /// The person pressed a button that starts `job`.
    pub(crate) fn start_package_job(&mut self, job: Job, cx: &mut Context<Self>) {
        let Some(project) = self.packages.project.clone() else {
            return;
        };
        // None of these changes the project.
        if !matches!(
            job,
            Job::CheckUpdates | Job::Look | Job::Browse { .. } | Job::Versions(_)
        ) {
            if let Some(kind) = blocked() {
                self.refuse(kind, cx);
                return;
            }
        }
        let request = match &job {
            Job::Add | Job::Look => self.add_request(cx),
            Job::ChangeVersion(id) => self.version_request(id, cx),
            Job::Versions(of) => AddRequest {
                github: of.repository.clone(),
                folder: of.folder.clone(),
                id: Some(of.id.clone()),
                ..AddRequest::default()
            },
            _ => AddRequest::default(),
        };
        if matches!(job, Job::Add | Job::Look | Job::ChangeVersion(_)) && request.github.is_empty()
        {
            return;
        }
        if matches!(job, Job::CopySample(_)) && self.packages.sample.is_none() {
            return;
        }
        // Allowing starts from its review, never from here.
        if matches!(job, Job::AllowCode(_)) {
            return;
        }
        let Some(token) = self.packages.session.begin(job.clone()) else {
            return;
        };
        self.packages.review_next = None;
        let (news, heard) = smol::channel::unbounded();
        let title = title_of(&job);
        self.packages.running = Some(match job {
            Job::CheckUpdates => ops::check_updates(title, project, news),
            Job::Versions(_) => ops::versions(title, request, news),
            Job::Look => ops::look(title, request, news),
            Job::Browse { now } => ops::browse(title, now, news),
            Job::CopySample(id) => {
                let path = self.packages.sample.take().map(|(_, path)| path);
                ops::copy_sample(title, id, path.unwrap_or_default(), project, news)
            }
            Job::New(id) => ops::in_project(title, id, false, project, news),
            Job::EditInProject(id) => ops::in_project(title, id, true, project, news),
            Job::ReviewCode(id) => ops::review_code(title, id, project, news),
            Job::TakeBackCode(id) => ops::take_back_code(title, id, project, news),
            job => ops::plan(title, job, request, project, news),
        });
        Self::listen(token, heard, cx);
        cx.notify();
    }

    fn refuse(&mut self, kind: FailureKind, cx: &mut Context<Self>) {
        self.packages.session.refuse(Failure {
            kind,
            detail: String::new(),
        });
        cx.notify();
    }

    fn listen(token: u64, heard: smol::channel::Receiver<News>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Ok(news) = heard.recv().await {
                if this
                    .update(cx, |this, cx| this.hear_package(token, news, cx))
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.packages.session.dropped(token);
                cx.notify();
            });
        })
        .detach();
    }

    fn hear_package(&mut self, token: u64, news: News, cx: &mut Context<Self>) {
        match news {
            News::Step(line) => self.packages.session.progress(token, line),
            News::Planned(result) => {
                // Asked for anew by each review.
                self.packages.turn_on = false;
                if let Some((token, plan)) = self.packages.session.planned(token, result) {
                    self.apply_plan(token, plan, cx);
                }
            }
            News::Applied(result) => {
                self.packages.session.applied(token, result);
                // Restored files of an allowed package may have a plugin
                // whose library is built already.
                crate::load_project_plugins(cx);
                self.reload(cx);
                // Native code that was just written is shown right away.
                if let Some(id) = self.packages.review_next.take() {
                    if self.packages.session.notice == Some(Notice::Done) {
                        self.start_package_job(Job::ReviewCode(id), cx);
                    }
                }
            }
            News::Reviewed(result) => {
                self.packages.session.reviewed(token, result);
                self.reload(cx);
            }
            News::Allowed(result) => {
                self.packages.session.allowed(token, result);
                // Its plugins can now be built for the editor, or no longer.
                crate::load_project_plugins(cx);
                self.reload(cx);
            }
            News::Checked(result) => {
                self.packages.session.checked(token, result);
                self.reload(cx);
            }
            News::Copied(result) => self.packages.session.copied(token, result),
            News::Versioned(result) => self.packages.session.versioned(token, result),
            News::Browsed(result) => self.packages.session.browsed(token, result),
            News::Looked(result) => self
                .packages
                .session
                .looked(token, result.map(|peek| *peek)),
        }
        cx.notify();
    }

    fn apply_plan(&mut self, token: u64, plan: Box<Plan>, cx: &mut Context<Self>) {
        let Some(project) = self.packages.project.clone() else {
            return;
        };
        let title = match &self.packages.session.activity {
            Activity::Working { job, .. } => title_of(job),
            _ => return,
        };
        let (news, heard) = smol::channel::unbounded();
        self.packages.running = Some(ops::apply(title, plan, project, news));
        Self::listen(token, heard, cx);
    }

    fn confirm_review(&mut self, cx: &mut Context<Self>) {
        if let Some(kind) = blocked() {
            // The review stays, to be confirmed once it has stopped.
            self.refuse(kind, cx);
            return;
        }
        let code = match &self.packages.session.activity {
            Activity::Review {
                job: Job::Add | Job::ChangeVersion(_) | Job::Update(_),
                preview,
                ..
            } => preview
                .incoming
                .iter()
                .find(|incoming| !incoming.plugins.is_empty())
                .map(|incoming| incoming.id.clone()),
            _ => None,
        };
        if let Some((token, mut plan)) = self.packages.session.confirm() {
            self.packages.review_next = code;
            self.packages.adding = false;
            let turned = if std::mem::take(&mut self.packages.turn_on) {
                plan.turn_on_plugins()
            } else {
                Ok(())
            };
            match turned {
                Ok(()) => self.apply_plan(token, plan, cx),
                Err(error) => self.packages.session.applied(token, Err(error.into())),
            }
            cx.notify();
        }
    }

    /// The person pressed Allow under the review of a package's code.
    fn allow_code(&mut self, cx: &mut Context<Self>) {
        if let Some(kind) = blocked() {
            // The review stays, to be allowed once it has stopped.
            self.refuse(kind, cx);
            return;
        }
        let Some(project) = self.packages.project.clone() else {
            return;
        };
        if let Some((token, review)) = self.packages.session.allow() {
            let title = title_of(&Job::AllowCode(review.package.clone()));
            let (news, heard) = smol::channel::unbounded();
            self.packages.running = Some(ops::allow_code(title, review, project, news));
            Self::listen(token, heard, cx);
            cx.notify();
        }
    }

    fn cancel_packages(&mut self, cx: &mut Context<Self>) {
        if let (Activity::Working { .. }, Some(running)) =
            (&self.packages.session.activity, &self.packages.running)
        {
            running.cancel();
        }
        self.packages.session.cancel();
        cx.notify();
    }

    fn add_request(&self, cx: &App) -> AddRequest {
        let text = |input: &Entity<InputState>| input.read(cx).text().to_string().trim().to_owned();
        let given = |input| Some(text(input)).filter(|text| !text.is_empty());
        AddRequest {
            github: text(&self.packages.address),
            version: given(&self.packages.version),
            rev: given(&self.packages.commit),
            folder: given(&self.packages.folder),
            id: given(&self.packages.id),
        }
    }

    /// The request that moves the listed package `id` to the typed version;
    /// empty when there is none typed.
    fn version_request(&self, id: &str, cx: &App) -> AddRequest {
        let version = self.packages.new_version.read(cx).text().to_string();
        let version = version.trim();
        let info = self.packages.overview.packages.iter().find(|p| p.id == id);
        match info {
            Some(info) if !version.is_empty() => AddRequest {
                github: info.repository.clone(),
                folder: info.folder.clone(),
                version: Some(version.to_owned()),
                rev: None,
                id: Some(info.id.clone()),
            },
            _ => AddRequest::default(),
        }
    }

    /// A version chosen on the Versions tab: an added package is moved to it,
    /// after the review; otherwise its page is shown.
    fn choose_version(
        &mut self,
        id: &str,
        version: &str,
        added: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.packages.versions_tab = None;
        let (input, job) = if added {
            (
                &self.packages.new_version,
                Job::ChangeVersion(id.to_owned()),
            )
        } else {
            // A commit typed in the form would contradict the version.
            self.packages
                .commit
                .update(cx, |input, cx| input.set_value("", window, cx));
            (&self.packages.version, Job::Look)
        };
        input.update(cx, |input, cx| {
            input.set_value(version.to_owned(), window, cx)
        });
        self.start_package_job(job, cx);
    }

    fn open_add_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [
            &self.packages.address,
            &self.packages.version,
            &self.packages.commit,
            &self.packages.folder,
            &self.packages.id,
        ] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.packages.session.peek = None;
        self.packages.versions_tab = None;
        self.packages.making = false;
        self.packages.browsing = false;
        self.packages.adding = true;
        cx.notify();
    }

    fn open_new_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.packages
            .local_id
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.packages.adding = false;
        self.packages.browsing = false;
        self.packages.making = true;
        cx.notify();
    }

    /// Show what the registry lists. Pressing the button is what asks GitHub.
    fn open_browse(&mut self, cx: &mut Context<Self>) {
        self.packages.adding = false;
        self.packages.making = false;
        self.packages.browsing = true;
        self.start_package_job(Job::Browse { now: false }, cx);
        cx.notify();
    }

    /// Look at a listed package: the add form, filled in for it.
    pub(crate) fn open_listing(
        &mut self,
        listing: &Listing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_add_form(window, cx);
        let request = listing.request();
        for (input, text) in [
            (&self.packages.address, Some(request.github)),
            (&self.packages.folder, request.folder),
            (&self.packages.id, request.id),
        ] {
            input.update(cx, |input, cx| {
                input.set_value(text.unwrap_or_default(), window, cx)
            });
        }
        self.start_package_job(Job::Look, cx);
    }

    fn render_browse(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let idle = self.packages.session.is_idle();
        let mut body = vec![
            heading(t!("Packages.Browse.Title").into_owned(), cx),
            text_line(t!("Packages.Browse.Unreviewed").into_owned(), cx),
            h_flex()
                .gap_2()
                .child(
                    div()
                        .w(px(320.))
                        .child(TextInput::new(&self.packages.find).small().cleanable()),
                )
                .child(
                    Button::new("read-registry-again")
                        .small()
                        .label(t!("Packages.Button.ReadAgain").into_owned())
                        .disabled(!idle)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.start_package_job(Job::Browse { now: true }, cx)
                        })),
                )
                .child(
                    Button::new("close-browse-packages")
                        .small()
                        .ghost()
                        .label(t!("Packages.Button.Close").into_owned())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.packages.browsing = false;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        ];
        let Some(registry) = &self.packages.session.registry else {
            return body;
        };
        if let Some(why) = &registry.outdated {
            let text = t!("Packages.Browse.Outdated", why = why).into_owned();
            body.push(warning_line(text, cx));
        }
        let text = self.packages.find.read(cx).text().to_string();
        let mut found = registry.search(&text);
        // Only those that a listed package has; with none, there is no filter.
        let listed = |category: &Category| {
            let categories = registry.packages.iter().flat_map(|p| &p.categories);
            categories.into_iter().any(|listed| listed == category)
        };
        let categories: Vec<Category> = Category::ALL.into_iter().filter(listed).collect();
        let chosen = self.packages.category.filter(|c| categories.contains(c));
        if let Some(chosen) = chosen {
            found.retain(|listing| listing.categories.contains(&chosen));
        }
        if !categories.is_empty() {
            let buttons = std::iter::once(None)
                .chain(categories.into_iter().map(Some))
                .enumerate()
                .map(|(n, category)| {
                    Button::new(("package-category", n))
                        .xsmall()
                        .label(category_label(category))
                        .map(|button| {
                            if category == chosen {
                                button.primary()
                            } else {
                                button.ghost()
                            }
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.packages.category = category;
                            cx.notify();
                        }))
                });
            body.push(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(buttons)
                    .into_any_element(),
            );
        }
        if found.is_empty() {
            let why = if registry.packages.is_empty() {
                t!("Packages.Browse.Empty")
            } else {
                t!("Packages.Browse.NothingFound")
            };
            body.push(text_line(why.into_owned(), cx));
        }
        for (n, listing) in found.iter().take(LISTED_SHOWN).enumerate() {
            body.push(self.render_listing(n, listing, cx));
        }
        if found.len() > LISTED_SHOWN {
            let more = found.len() - LISTED_SHOWN;
            body.push(text_line(
                t!("Packages.Browse.More", count = more).into_owned(),
                cx,
            ));
        }
        body
    }

    fn render_listing(&self, n: usize, listing: &Listing, cx: &mut Context<Self>) -> AnyElement {
        let mut from = Vec::new();
        if let Some(version) = &listing.version {
            from.push(version.to_string());
        }
        from.extend(listing.released.clone());
        from.extend([listing.author.clone(), listing.id.clone()]);
        if let Some(has_code) = listing.has_code {
            let kind = if has_code {
                t!("Packages.Browse.Code")
            } else {
                t!("Packages.Browse.Content")
            };
            from.push(kind.into_owned());
        }
        let too_new = listing
            .version
            .as_ref()
            .filter(|_| listing.needs_newer_engine(&package_manager::engine_version()));
        let packages = &self.packages.overview.packages;
        if packages.iter().any(|package| package.id == listing.id) {
            from.push(t!("Packages.Browse.InProject").into_owned());
        }
        let chosen = listing.clone();
        let replaced = listing.replaced_by.clone().map(|other| {
            let registry = self.packages.session.registry.as_ref();
            let name = registry
                .and_then(|registry| registry.packages.iter().find(|p| p.id == other))
                .map_or_else(|| other.clone(), |p| p.name.clone());
            h_flex()
                .gap_2()
                .items_center()
                .child(warning_line(
                    t!("Packages.Browse.ReplacedBy", name = name).into_owned(),
                    cx,
                ))
                .child(
                    Button::new(("show-replacement", n))
                        .xsmall()
                        .ghost()
                        .label(t!("Packages.Button.ShowReplacement").into_owned())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.packages.category = None;
                            let other = other.clone();
                            this.packages
                                .find
                                .update(cx, |find, cx| find.set_value(other, window, cx));
                            cx.notify();
                        })),
                )
        });
        h_flex()
            .w_full()
            .p_3()
            .gap_3()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .child(listing_icon(listing, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(heading(listing.name.clone(), cx))
                    .when(!listing.description.is_empty(), |this| {
                        this.child(text_line(listing.description.clone(), cx))
                    })
                    .child(text_line(from.join(" · "), cx))
                    .when_some(too_new, |this, version| {
                        let text = t!("Packages.Browse.NeedsNewer", version = version.to_string());
                        this.child(warning_line(text.into_owned(), cx))
                    })
                    .children(replaced),
            )
            .child(
                Button::new(("open-listed-package", n))
                    .small()
                    .label(t!("Packages.Button.Details").into_owned())
                    .disabled(!self.packages.session.is_idle())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_listing(&chosen, window, cx)
                    })),
            )
            .into_any_element()
    }

    fn create_package(&mut self, cx: &mut Context<Self>) {
        let id = self.packages.local_id.read(cx).text().to_string();
        let id = id.trim();
        if id.is_empty() {
            return;
        }
        // The form stays open while packages cannot be changed.
        self.packages.making = blocked().is_some();
        self.start_package_job(Job::New(id.to_owned()), cx);
    }

    fn render_new_form(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let idle = self.packages.session.is_idle();
        vec![
            heading(t!("Packages.New.Title").into_owned(), cx),
            text_line(t!("Packages.New.Explain").into_owned(), cx),
            v_flex()
                .gap_1()
                .max_w(px(520.))
                .child(text_line(t!("Packages.New.Id").into_owned(), cx))
                .child(TextInput::new(&self.packages.local_id).small())
                .into_any_element(),
            h_flex()
                .gap_2()
                .child(
                    Button::new("create-package")
                        .small()
                        .primary()
                        .label(t!("Packages.Button.Create").into_owned())
                        .disabled(!idle)
                        .on_click(cx.listener(|this, _, _, cx| this.create_package(cx))),
                )
                .child(
                    Button::new("close-new-package")
                        .small()
                        .ghost()
                        .label(t!("Packages.Button.Close").into_owned())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.packages.making = false;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        ]
    }

    /// The title bar's buttons.
    pub(crate) fn render_package_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.packages.project.is_none() {
            return Vec::new();
        }
        let idle = self.packages.session.is_idle();
        let mut buttons = Vec::new();
        if !self.packages.overview.packages.is_empty() {
            buttons.push(
                Button::new("check-package-updates")
                    .ghost()
                    .xsmall()
                    .label(t!("Packages.Button.Check").into_owned())
                    .disabled(!idle)
                    .on_click(
                        cx.listener(|this, _, _, cx| this.start_package_job(Job::CheckUpdates, cx)),
                    )
                    .into_any_element(),
            );
        }
        buttons.push(
            Button::new("new-package")
                .ghost()
                .xsmall()
                .label(t!("Packages.Button.NewPackage").into_owned())
                .disabled(!idle)
                .on_click(cx.listener(|this, _, window, cx| this.open_new_form(window, cx)))
                .into_any_element(),
        );
        buttons.push(
            Button::new("browse-packages")
                .ghost()
                .xsmall()
                .label(t!("Packages.Button.Browse").into_owned())
                .tooltip(t!("Packages.Button.BrowseTooltip").into_owned())
                .disabled(!idle)
                .on_click(cx.listener(|this, _, _, cx| this.open_browse(cx)))
                .into_any_element(),
        );
        buttons.push(
            Button::new("add-package")
                .primary()
                .xsmall()
                .label(t!("Packages.Button.Add").into_owned())
                .tooltip(t!("Packages.Button.AddTooltip").into_owned())
                .disabled(!idle)
                .on_click(cx.listener(|this, _, window, cx| this.open_add_form(window, cx)))
                .into_any_element(),
        );
        buttons
    }

    /// Progress, what the last job came to, and packages that wait for a
    /// restore.
    pub(crate) fn render_package_banners(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut banners = Vec::new();
        if let Activity::Working {
            job,
            step,
            cancelling,
            ..
        } = &self.packages.session.activity
        {
            let detail = if *cancelling {
                Some(t!("Packages.Progress.Cancelling").into_owned())
            } else {
                step.clone()
            };
            let cancel = Button::new("cancel-package-job")
                .small()
                .ghost()
                .label(t!("Packages.Button.Cancel").into_owned())
                .disabled(*cancelling)
                .on_click(cx.listener(|this, _, _, cx| this.cancel_packages(cx)));
            banners.push(banner(title_of(job), detail, Some(cancel), false, cx));
        }
        if let Some(notice) = &self.packages.session.notice {
            let (text, detail, warns) = match notice {
                Notice::Allowed(id) => (
                    t!("Packages.Notice.Allowed", id = id).into_owned(),
                    None,
                    false,
                ),
                Notice::TakenBack(id) => (
                    t!("Packages.Notice.TakenBack", id = id).into_owned(),
                    Some(t!("Packages.Notice.StillLoaded").into_owned()),
                    false,
                ),
                Notice::Done => (t!("Packages.Notice.Done").into_owned(), None, false),
                Notice::Copied(folder) => (
                    t!("Packages.Notice.Copied", folder = folder).into_owned(),
                    None,
                    false,
                ),
                Notice::Cancelled => (t!("Packages.Notice.Cancelled").into_owned(), None, false),
                Notice::UpToDate => (t!("Packages.Notice.UpToDate").into_owned(), None, false),
                Notice::UpdatesFound(count) => (
                    t!("Packages.Notice.UpdatesFound", count = count).into_owned(),
                    None,
                    false,
                ),
                Notice::NothingNewer(why) => (
                    t!("Packages.Notice.NothingNewer").into_owned(),
                    Some(why.join("\n")).filter(|why| !why.is_empty()),
                    false,
                ),
                Notice::Failed(failure) => (
                    headline(failure.kind),
                    Some(failure.detail.clone()).filter(|d| !d.is_empty()),
                    true,
                ),
            };
            let close = Button::new("close-package-notice")
                .small()
                .ghost()
                .label(t!("Packages.Button.Close").into_owned())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.packages.session.notice = None;
                    cx.notify();
                }));
            banners.push(banner(text, detail, Some(close), warns, cx));
        }
        let waiting: Vec<&str> = self
            .packages
            .code
            .iter()
            .filter(|(_, code)| code.waiting)
            .map(|(id, _)| id.as_str())
            .collect();
        if let Some(first) = waiting.first() {
            let text = t!("Packages.Banner.Code", ids = waiting.join(", ")).into_owned();
            let review = self.review_code_button("review-package-code-banner", first, cx);
            banners.push(banner(text, None, Some(review), true, cx));
        }
        if let Some(why) = &self.packages.unreadable {
            let text = t!("Packages.Banner.Unreadable", why = why).into_owned();
            banners.push(banner(text, None, None, true, cx));
        }
        let missing: Vec<&str> = self
            .packages
            .overview
            .packages
            .iter()
            .filter(|p| !p.downloaded)
            .map(|p| p.id.as_str())
            .collect();
        let text = match &self.packages.overview.disagreement {
            Some(why) => Some(t!("Packages.Banner.Changed", why = why).into_owned()),
            None if !missing.is_empty() => {
                Some(t!("Packages.Banner.Missing", ids = missing.join(", ")).into_owned())
            }
            None => None,
        };
        if let Some(text) = text {
            let restore = self.restore_button("restore-packages-banner", cx);
            banners.push(banner(text, None, Some(restore), true, cx));
        } else if self.packages.stale {
            let text = t!("Packages.Banner.Stale").into_owned();
            let apply = self
                .restore_button("apply-packages-banner", cx)
                .label(t!("Packages.Button.Apply").into_owned());
            banners.push(banner(text, None, Some(apply), true, cx));
        }
        banners
    }

    pub(crate) fn review_code_button(
        &self,
        element: impl Into<ElementId>,
        package: &str,
        cx: &mut Context<Self>,
    ) -> Button {
        let package = package.to_owned();
        Button::new(element)
            .small()
            .label(t!("Packages.Button.ReviewCode").into_owned())
            .disabled(!self.packages.session.is_idle())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.start_package_job(Job::ReviewCode(package.clone()), cx)
            }))
    }

    fn restore_button(&self, id: &'static str, cx: &mut Context<Self>) -> Button {
        Button::new(id)
            .small()
            .primary()
            .label(t!("Packages.Button.Restore").into_owned())
            .disabled(!self.packages.session.is_idle())
            .on_click(cx.listener(|this, _, _, cx| this.start_package_job(Job::Restore, cx)))
    }

    /// The registry, a form or the review, in place of the list while one is open.
    pub(crate) fn render_package_pane(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let body = match &self.packages.session.activity {
            Activity::Review { job, preview, .. } => self.render_review(job, preview, cx),
            Activity::Consent { review } => self.render_consent(review, cx),
            _ if self.packages.adding => match &self.packages.session.peek {
                // A look shows the package's page in place of the form.
                Some(peek) => self.render_peek(peek, window, cx),
                None => self.render_add_form(cx),
            },
            _ if self.packages.making => self.render_new_form(cx),
            _ if self.packages.browsing => self.render_browse(cx),
            _ => return None,
        };
        Some(
            v_flex()
                .id("package-pane")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .p_5()
                .gap_3()
                .children(body)
                .into_any_element(),
        )
    }

    fn render_add_form(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let idle = self.packages.session.is_idle();
        let fields = [
            (t!("Packages.Add.Address"), &self.packages.address),
            (t!("Packages.Add.Version"), &self.packages.version),
            (t!("Packages.Add.Commit"), &self.packages.commit),
            (t!("Packages.Add.Folder"), &self.packages.folder),
            (t!("Packages.Add.Id"), &self.packages.id),
        ];
        let mut body = vec![
            heading(t!("Packages.Add.Title").into_owned(), cx),
            text_line(t!("Packages.Add.Code").into_owned(), cx),
        ];
        body.extend(fields.map(|(label, input)| {
            v_flex()
                .gap_1()
                .max_w(px(520.))
                .child(text_line(label.into_owned(), cx))
                .child(TextInput::new(input).small())
                .into_any_element()
        }));
        body.push(text_line(t!("Packages.Add.Downloads").into_owned(), cx));
        body.push(
            h_flex()
                .gap_2()
                .child(
                    Button::new("review-package")
                        .small()
                        .primary()
                        .label(t!("Packages.Button.Review").into_owned())
                        .disabled(!idle)
                        .on_click(
                            cx.listener(|this, _, _, cx| this.start_package_job(Job::Add, cx)),
                        ),
                )
                .child(
                    Button::new("look-at-package")
                        .small()
                        .label(t!("Packages.Button.Look").into_owned())
                        .disabled(!idle)
                        .on_click(
                            cx.listener(|this, _, _, cx| this.start_package_job(Job::Look, cx)),
                        ),
                )
                .child(
                    Button::new("close-add-package")
                        .small()
                        .ghost()
                        .label(t!("Packages.Button.Close").into_owned())
                        .disabled(!idle)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.packages.adding = false;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        );
        body
    }

    fn render_review(
        &self,
        job: &Job,
        preview: &Preview,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (title, confirm) = match job {
            Job::Add => (
                t!("Packages.Review.Title.Add"),
                t!("Packages.Button.Confirm.Add"),
            ),
            Job::Remove(_) => (
                t!("Packages.Review.Title.Remove"),
                t!("Packages.Button.Confirm.Remove"),
            ),
            Job::Update(_) => (
                t!("Packages.Review.Title.Update"),
                t!("Packages.Button.Confirm.Update"),
            ),
            Job::ChangeVersion(_) => (
                t!("Packages.Review.Title.ChangeVersion"),
                t!("Packages.Button.Confirm.ChangeVersion"),
            ),
            Job::ReturnToPublished(_) => (
                t!("Packages.Review.Title.Return"),
                t!("Packages.Button.Confirm.Return"),
            ),
            Job::Restore
            | Job::Look
            | Job::Browse { .. }
            | Job::CheckUpdates
            | Job::CopySample(_)
            | Job::New(_)
            | Job::EditInProject(_)
            | Job::ReviewCode(_)
            | Job::AllowCode(_)
            | Job::TakeBackCode(_)
            | Job::Versions(_) => (
                t!("Packages.Review.Title.Restore"),
                t!("Packages.Button.Confirm.Restore"),
            ),
        };
        let with_code = preview.incoming.iter().any(|i| !i.plugins.is_empty());
        let confirm = if with_code && *job == Job::Add {
            t!("Packages.Button.Confirm.AddCode")
        } else {
            confirm
        };
        let mut body = vec![
            heading(title.into_owned(), cx),
            heading(t!("Packages.Review.Changes").into_owned(), cx),
        ];
        for change in &preview.changes {
            let line = match (&change.from, &change.to) {
                (None, Some(to)) => t!("Packages.Review.Added", id = change.id, to = to),
                (Some(from), Some(to)) => t!(
                    "Packages.Review.Changed",
                    id = change.id,
                    from = from,
                    to = to
                ),
                (from, None) => t!(
                    "Packages.Review.Removed",
                    id = change.id,
                    from = from.clone().unwrap_or_default()
                ),
            };
            body.push(text_line(line.into_owned(), cx));
        }
        if preview.changes.is_empty() {
            body.push(text_line(
                t!("Packages.Review.NoVersionChange").into_owned(),
                cx,
            ));
        }
        body.extend(preview.notes.iter().map(|n| text_line(n.clone(), cx)));
        if preview.download_bytes > 0 {
            let total = size(preview.download_bytes);
            body.push(text_line(
                t!("Packages.Review.Download", size = total).into_owned(),
                cx,
            ));
        }
        if matches!(job, Job::ReturnToPublished(_)) {
            if preview.lost.is_empty() {
                body.push(text_line(
                    t!("Packages.Review.NothingLost").into_owned(),
                    cx,
                ));
            } else {
                body.push(heading(t!("Packages.Review.Lost").into_owned(), cx));
                body.extend(
                    preview
                        .lost
                        .iter()
                        .take(FILES_SHOWN)
                        .map(|file| text_line(file.clone(), cx)),
                );
                if preview.lost.len() > FILES_SHOWN {
                    let more = preview.lost.len() - FILES_SHOWN;
                    body.push(text_line(
                        t!("Packages.Review.MoreFiles", count = more).into_owned(),
                        cx,
                    ));
                }
            }
        }
        if matches!(job, Job::Remove(_)) {
            body.push(text_line(
                t!("Packages.Review.RemoveWarning").into_owned(),
                cx,
            ));
            if preview.used_by.is_empty() {
                body.push(text_line(t!("Packages.Review.NoUseFound").into_owned(), cx));
            } else {
                body.push(heading(t!("Packages.Review.UsedBy").into_owned(), cx));
                body.extend(
                    preview
                        .used_by
                        .iter()
                        .map(|used| text_line(used.clone(), cx)),
                );
            }
            if preview.used_by_incomplete {
                body.push(text_line(
                    t!("Packages.Review.UseIncomplete").into_owned(),
                    cx,
                ));
            }
        }
        if !preview.turn_on.is_empty() {
            body.push(text_line(
                t!(
                    "Packages.Review.TurnOn",
                    plugins = preview.turn_on.join(", ")
                )
                .into_owned(),
                cx,
            ));
            let label = if self.packages.turn_on {
                t!("Packages.Button.TurnOnChosen")
            } else {
                t!("Packages.Button.TurnOn")
            };
            body.push(
                h_flex()
                    .child(
                        Button::new("turn-on-plugins")
                            .small()
                            .ghost()
                            .label(label.into_owned())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.packages.turn_on = !this.packages.turn_on;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        for (n, incoming) in preview.incoming.iter().enumerate() {
            body.push(render_incoming(n, incoming, cx));
        }
        body.push(
            h_flex()
                .gap_2()
                .child(
                    Button::new("confirm-package-change")
                        .small()
                        .primary()
                        .label(confirm.into_owned())
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_review(cx))),
                )
                .child(
                    Button::new("cancel-package-change")
                        .small()
                        .ghost()
                        .label(t!("Packages.Button.Cancel").into_owned())
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_packages(cx))),
                )
                .into_any_element(),
        );
        body
    }

    /// What a package's native code is, for the person to allow or not. Every
    /// crate is listed: the permission covers exactly these.
    fn render_consent(&self, review: &Review, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let title = t!(
            "Packages.Code.Title",
            id = &review.package,
            version = &review.version
        );
        let mut body = vec![
            heading(title.into_owned(), cx),
            warning_line(t!("Packages.Code.Warning").into_owned(), cx),
        ];
        if review.other_engine {
            let here = package_manager::engine_version();
            let text = match &review.engine {
                Some(wrote) => t!("Packages.Code.OtherEngine", wrote = wrote, here = here),
                None => t!("Packages.Code.UnknownEngine", here = here),
            };
            body.push(warning_line(text.into_owned(), cx));
        }
        body.push(text_line(
            t!("Packages.Details.Source", source = review.origin.github).into_owned(),
            cx,
        ));
        body.push(commit_line(&review.origin.commit, cx));
        let comparison = review.comparison();
        if let Some(before) = &review.before {
            body.push(text_line(
                t!("Packages.Code.Before", version = before.version).into_owned(),
                cx,
            ));
        }
        if let Some(before) = review.moved_from() {
            let now = &review.origin.github;
            let text = t!("Packages.Code.Moved", before = before, now = now);
            body.push(warning_line(text.into_owned(), cx));
        }
        let page = comparison.clone().unwrap_or_else(|| review.origin.page());
        body.push(
            h_flex()
                .child(
                    Button::new("open-package-code")
                        .small()
                        .label(
                            if comparison.is_some() {
                                t!("Packages.Button.Compare")
                            } else {
                                t!("Packages.Button.ReadCode")
                            }
                            .into_owned(),
                        )
                        .on_click(move |_, _, cx| cx.open_url(&page)),
                )
                .into_any_element(),
        );
        body.push(text_line(t!("Packages.Code.Checked").into_owned(), cx));
        body.push(heading(t!("Packages.Code.Plugins").into_owned(), cx));
        body.extend(
            review
                .plugins
                .iter()
                .map(|(id, name)| text_line(format!("{name} ({id})"), cx)),
        );
        body.extend(review.external.iter().map(|files| {
            let text = t!(
                "Packages.Code.VendorFiles",
                name = files.name,
                version = files.version,
                vendor = files.vendor,
                host = files.host,
                size = size(files.bytes)
            );
            text_line(text.into_owned(), cx)
        }));
        let code_line = |line: &String, cx: &mut Context<Self>| {
            div()
                .font_family(tokens::MONO)
                .child(text_line(line.clone(), cx))
                .into_any_element()
        };
        if review.before.is_some() {
            let new = review.new_crates();
            if new.is_empty() {
                body.push(text_line(t!("Packages.Code.NothingNew").into_owned(), cx));
            } else {
                body.push(heading(t!("Packages.Code.New").into_owned(), cx));
                body.extend(new.iter().map(|line| code_line(line, cx)));
            }
        }
        body.push(heading(t!("Packages.Code.Crates").into_owned(), cx));
        let crates = review.all_crates();
        if crates.is_empty() {
            body.push(text_line(t!("Packages.Code.NoCrates").into_owned(), cx));
        }
        body.extend(crates.iter().map(|line| code_line(line, cx)));
        body.extend(review.from_other_hosts().iter().map(|(name, host)| {
            let text = t!("Packages.Code.OtherHost", name = name, host = host);
            warning_line(text.into_owned(), cx)
        }));
        body.push(text_line(t!("Packages.Code.Scope").into_owned(), cx));
        body.push(
            h_flex()
                .gap_2()
                .child(
                    Button::new("allow-package-code")
                        .small()
                        .primary()
                        .label(
                            if review.other_engine {
                                t!("Packages.Button.TryAnyway")
                            } else {
                                t!("Packages.Button.AllowCode")
                            }
                            .into_owned(),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.allow_code(cx))),
                )
                .child(
                    Button::new("keep-package-code-out")
                        .small()
                        .ghost()
                        .label(t!("Packages.Button.NotNow").into_owned())
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_packages(cx))),
                )
                .into_any_element(),
        );
        body
    }

    /// A package's details, in the details pane.
    pub(crate) fn render_package_details(
        &self,
        entry: &Entry,
        row: &PackageRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let info = &row.info;
        let idle = self.packages.session.is_idle();
        let nothing = || t!("Packages.Details.Nothing").into_owned();
        let list = |ids: &[String]| {
            if ids.is_empty() {
                nothing()
            } else {
                ids.join(", ")
            }
        };
        // The version, license, source and description are on the page.
        let mut lines = Vec::new();
        if let Some(folder) = &info.local {
            lines.push(t!("Packages.Details.Local", folder = folder).into_owned());
        }
        if info.version.is_none() {
            lines.push(t!("Packages.Details.NotLocked").into_owned());
        }
        if info.version.is_some() && info.local.is_none() {
            let bytes = size(info.bytes);
            lines.push(t!("Packages.Details.Size", size = bytes).into_owned());
        }
        lines.push(t!("Packages.Details.Needs", ids = list(&info.requires)).into_owned());
        lines.push(t!("Packages.Details.NeededBy", ids = list(&info.needed_by)).into_owned());
        lines.push(t!("Packages.Details.Content", id = info.id).into_owned());
        if info.pinned {
            lines.push(t!("Packages.Details.Pinned").into_owned());
        }
        if !info.listed {
            lines.push(t!("Packages.Details.Brought").into_owned());
        }

        let mut actions = Vec::new();
        if let Some(code) = self.packages.code.get(&info.id) {
            let plugins = code.plugins.join(", ");
            lines.push(t!("Packages.Code.Has", plugins = plugins).into_owned());
            lines.push(if code.allowed && code.other_engine {
                t!("Packages.Code.HeldBack").into_owned()
            } else if code.allowed {
                t!("Packages.Code.Allowed").into_owned()
            } else {
                t!("Packages.Code.NotAllowed").into_owned()
            });
            actions.push(
                self.review_code_button("review-package-code", &info.id, cx)
                    .into_any_element(),
            );
            if code.allowed {
                let id = info.id.clone();
                actions.push(
                    Button::new("take-back-package-code")
                        .small()
                        .ghost()
                        .label(t!("Packages.Button.TakeBackCode").into_owned())
                        .disabled(!idle)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.start_package_job(Job::TakeBackCode(id.clone()), cx)
                        }))
                        .into_any_element(),
                );
            }
        }
        if let PackageState::Update(version) = &row.state {
            let id = info.id.clone();
            actions.push(
                Button::new("update-package")
                    .small()
                    .primary()
                    .label(t!("Packages.Button.Update", version = version).into_owned())
                    .disabled(!idle)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.start_package_job(Job::Update(Some(id.clone())), cx)
                    }))
                    .into_any_element(),
            );
        }
        if row.state == PackageState::Missing {
            actions.push(
                self.restore_button("restore-package", cx)
                    .into_any_element(),
            );
        }
        if info.listed {
            let id = info.id.clone();
            actions.push(
                Button::new("remove-package")
                    .small()
                    .ghost()
                    .label(t!("Packages.Button.Remove").into_owned())
                    .disabled(!idle)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.start_package_job(Job::Remove(id.clone()), cx)
                    }))
                    .into_any_element(),
            );
        }
        // A second press, after saying where the copy goes.
        let mut edit = Vec::new();
        if info.local.is_none() && info.downloaded && info.version.is_some() {
            let id = info.id.clone();
            let chosen = self.packages.edit.as_ref() == Some(&info.id);
            if chosen {
                let folder = package_manager::local_folder(&info.id);
                edit.push(text_line(
                    t!("Packages.Details.EditExplain", folder = folder).into_owned(),
                    cx,
                ));
            }
            let button = Button::new("edit-package-in-project")
                .small()
                .label(t!("Packages.Button.Edit").into_owned())
                .disabled(!idle)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.packages.edit.as_ref() == Some(&id) {
                        this.packages.edit = None;
                        this.start_package_job(Job::EditInProject(id.clone()), cx);
                    } else {
                        this.packages.edit = Some(id.clone());
                        cx.notify();
                    }
                }));
            let button = if chosen {
                button.primary()
            } else {
                button.ghost()
            };
            edit.push(h_flex().child(button).into_any_element());
        }

        if info.published {
            let id = info.id.clone();
            actions.push(
                Button::new("return-package")
                    .small()
                    .ghost()
                    .label(t!("Packages.Button.Return").into_owned())
                    .disabled(!idle)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.start_package_job(Job::ReturnToPublished(id.clone()), cx)
                    }))
                    .into_any_element(),
            );
        }

        let samples = self.render_samples(info, idle, cx);
        let vendors = (!entry.external.is_empty()).then(|| render_external(entry, cx));

        // Below the README: what only a package in the project has.
        let mut below = vec![heading(t!("Packages.Details.InProject").into_owned(), cx)];
        below.extend(
            lines
                .into_iter()
                .filter(|line| !line.is_empty())
                .map(|line| text_line(line, cx)),
        );
        below.extend(edit);
        below.extend(samples);
        actions.insert(0, text_line(state_label(row), cx));
        let versions = (info.local.is_none() && !info.repository.is_empty()).then(|| VersionsOf {
            repository: info.repository.clone(),
            folder: info.folder.clone(),
            id: info.id.clone(),
        });
        // Only a listed, locked package is moved to another version.
        let change = (info.listed && info.version.is_some()).then_some(true);
        let page = PackagePage {
            versions,
            current: info.version.clone(),
            change,
            actions,
            above: vendors.into_iter().collect(),
            below,
        };
        v_flex()
            .id("package-details")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .gap_3()
            .children(self.render_package_page(entry, page, window, cx))
            .into_any_element()
    }

    /// The page of a release that is not added yet.
    fn render_peek(
        &self,
        peek: &Peek,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let entry = peek_entry(peek);
        let mut below = Vec::new();
        if let Some(engine) = &peek.newer_engine {
            below.push(warning_line(
                t!("Packages.Peek.Engine", engine = engine).into_owned(),
                cx,
            ));
        }
        if peek.has_code {
            below.push(warning_line(t!("Packages.Peek.Code").into_owned(), cx));
        }
        if !peek.dependencies.is_empty() {
            let ids = peek.dependencies.join(", ");
            below.push(text_line(
                t!("Packages.Details.Needs", ids = ids).into_owned(),
                cx,
            ));
        }
        if !peek.requires.is_empty() {
            let plugins = peek.requires.join(", ");
            below.push(text_line(
                t!("Packages.Peek.Plugins", plugins = plugins).into_owned(),
                cx,
            ));
        }
        below.extend(peek.notes.iter().map(|note| text_line(note.clone(), cx)));
        below.push(text_line(t!("Packages.Peek.Unchecked").into_owned(), cx));
        let idle = self.packages.session.is_idle();
        let actions = vec![Button::new("add-shown-package")
            .small()
            .primary()
            .label(t!("Packages.Button.Add").into_owned())
            .disabled(!idle)
            .on_click(cx.listener(|this, _, _, cx| this.start_package_job(Job::Add, cx)))
            .into_any_element()];
        let page = PackagePage {
            versions: Some(VersionsOf {
                repository: peek.repository.clone(),
                folder: peek.folder.clone(),
                id: peek.id.clone(),
            }),
            current: Some(peek.version.clone()),
            change: Some(false),
            actions,
            above: Vec::new(),
            below,
        };
        let back = Button::new("back-to-add-form")
            .small()
            .ghost()
            .label(t!("Packages.Button.Back").into_owned())
            .disabled(!idle)
            .on_click(cx.listener(|this, _, _, cx| {
                this.packages.session.peek = None;
                this.packages.versions_tab = None;
                cx.notify();
            }));
        let mut body = vec![h_flex().child(back).into_any_element()];
        body.extend(self.render_package_page(&entry, page, window, cx));
        body
    }

    /// A downloaded package's samples, each to be copied into the project
    /// after a second press that names where it goes.
    fn render_samples(
        &self,
        info: &package_manager::PackageInfo,
        idle: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if info.samples.is_empty() {
            return Vec::new();
        }
        let mut lines = vec![heading(t!("Packages.Details.Samples").into_owned(), cx)];
        for (n, sample) in info.samples.iter().enumerate() {
            let chosen = (info.id.clone(), sample.path.clone());
            let row = h_flex().gap_2().child(text_line(sample.name.clone(), cx));
            let row = if self.packages.sample.as_ref() == Some(&chosen) {
                let folder = package_manager::sample_destination(&info.id, &sample.path);
                let id = info.id.clone();
                row.child(text_line(
                    t!("Packages.Details.CopyTo", folder = folder).into_owned(),
                    cx,
                ))
                .child(
                    Button::new(("confirm-sample", n))
                        .small()
                        .primary()
                        .label(t!("Packages.Button.Copy").into_owned())
                        .disabled(!idle)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.start_package_job(Job::CopySample(id.clone()), cx)
                        })),
                )
                .child(
                    Button::new(("keep-sample", n))
                        .small()
                        .ghost()
                        .label(t!("Packages.Button.Cancel").into_owned())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.packages.sample = None;
                            cx.notify();
                        })),
                )
            } else {
                row.child(
                    Button::new(("copy-sample", n))
                        .small()
                        .ghost()
                        .label(t!("Packages.Button.CopyToProject").into_owned())
                        .disabled(!idle)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.packages.sample = Some(chosen.clone());
                            cx.notify();
                        })),
                )
            };
            lines.push(row.into_any_element());
        }
        lines
    }
}

/// A package's state, as the list and the details say it.
pub(crate) fn state_label(row: &PackageRow) -> String {
    match &row.state {
        PackageState::Installed => t!("Packages.State.Installed"),
        PackageState::Missing => t!("Packages.State.Missing"),
        PackageState::Update(version) => t!("Packages.State.Update", version = version),
    }
    .into_owned()
}

/// The name of a category; of `None`, of all of them.
fn category_label(category: Option<Category>) -> String {
    match category {
        None => t!("Packages.Category.All"),
        Some(Category::Languages) => t!("Packages.Category.Languages"),
        Some(Category::Rendering) => t!("Packages.Category.Rendering"),
        Some(Category::Gameplay) => t!("Packages.Category.Gameplay"),
        Some(Category::Assets) => t!("Packages.Category.Assets"),
        Some(Category::EditorTools) => t!("Packages.Category.EditorTools"),
    }
    .into_owned()
}

/// A listing's icon, framed like a plugin's in the list.
fn listing_icon(listing: &Listing, cx: &App) -> AnyElement {
    let frame = div()
        .size_11()
        .flex_shrink_0()
        .rounded_lg()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center();
    match &listing.icon {
        Some((format, bytes)) => {
            let image = Image::from_bytes(ui_common::image_format(*format), bytes.clone());
            frame
                .child(
                    img(std::sync::Arc::new(image))
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element()
        }
        None => frame
            .border_1()
            .border_color(cx.theme().border)
            .child(
                Icon::new(IconName::Box)
                    .size(tokens::ICON_LARGE)
                    .text_color(cx.theme().muted_foreground),
            )
            .into_any_element(),
    }
}

fn heading(text: String, cx: &App) -> AnyElement {
    div()
        .text_sm()
        .font_semibold()
        .text_color(cx.theme().foreground)
        .child(text)
        .into_any_element()
}

fn text_line(text: String, cx: &App) -> AnyElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .into_any_element()
}

/// The icon carries the colour: small text in it is hard to read.
pub(crate) fn warning_line(text: String, cx: &App) -> AnyElement {
    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .text_xs()
        .child(
            Icon::new(IconName::TriangleAlert)
                .size(tokens::ICON_ROW)
                .flex_shrink_0()
                .text_color(cx.theme().warning),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(cx.theme().foreground)
                .child(text),
        )
        .into_any_element()
}

/// The whole hash: a part of it could be another commit's too.
fn commit_line(commit: &str, cx: &App) -> AnyElement {
    let text = t!("Packages.Details.Commit", commit = commit).into_owned();
    div()
        .font_family(tokens::MONO)
        .child(text_line(text, cx))
        .into_any_element()
}

/// One line across the window, with a button.
fn banner(
    text: String,
    detail: Option<String>,
    button: Option<Button>,
    warns: bool,
    cx: &App,
) -> AnyElement {
    let text = if warns {
        warning_line(text, cx)
    } else {
        text_line(text, cx)
    };
    h_flex()
        .w_full()
        .flex_shrink_0()
        .px_4()
        .py_2()
        .gap_3()
        .items_center()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(text)
                .children(detail.map(|detail| text_line(detail, cx))),
        )
        .when_some(button, |this, button| this.child(button))
        .into_any_element()
}

/// What one package of a plan brings: its identity and its files.
fn render_incoming(n: usize, incoming: &Incoming, cx: &App) -> AnyElement {
    let total = size(incoming.bytes);
    let mut block = v_flex()
        .w_full()
        .p_3()
        .gap_1()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .child(heading(
            format!("{} {}", incoming.name, incoming.version),
            cx,
        ))
        .child(text_line(
            format!("{} · {}", incoming.id, incoming.source),
            cx,
        ))
        .child(commit_line(&incoming.commit, cx));
    if !incoming.description.is_empty() {
        block = block.child(text_line(incoming.description.clone(), cx));
    }
    let license = if incoming.license.is_empty() {
        t!("Packages.Details.NoLicense").into_owned()
    } else {
        incoming.license.clone()
    };
    block = block.child(text_line(
        t!("Packages.Details.License", license = license).into_owned(),
        cx,
    ));
    if !incoming.plugins.is_empty() {
        let plugins = incoming.plugins.join(", ");
        block = block.child(warning_line(
            t!("Packages.Review.Code", plugins = plugins).into_owned(),
            cx,
        ));
    }
    if !incoming.requires.is_empty() {
        let ids = incoming.requires.join(", ");
        block = block.child(text_line(
            t!("Packages.Details.Needs", ids = ids).into_owned(),
            cx,
        ));
    }
    if incoming.files.is_empty() {
        return block
            .child(text_line(
                t!("Packages.Review.FilesAlreadyHere", size = total).into_owned(),
                cx,
            ))
            .into_any_element();
    }
    let count = incoming.files.len();
    let files = incoming
        .files
        .iter()
        .take(FILES_SHOWN)
        .map(|(path, bytes)| {
            h_flex()
                .w_full()
                .gap_3()
                .justify_between()
                .font_family(tokens::MONO)
                .child(text_line(path.clone(), cx))
                .child(text_line(size(*bytes), cx))
        });
    block
        .child(text_line(
            t!("Packages.Review.Files", count = count, size = total).into_owned(),
            cx,
        ))
        .child(
            v_flex()
                .id(("package-files", n))
                .w_full()
                .max_h(px(220.))
                .overflow_y_scroll()
                .children(files),
        )
        .when(count > FILES_SHOWN, |this| {
            let more = count - FILES_SHOWN;
            this.child(text_line(
                t!("Packages.Review.MoreFiles", count = more).into_owned(),
                cx,
            ))
        })
        .into_any_element()
}
