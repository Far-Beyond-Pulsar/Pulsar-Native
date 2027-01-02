//! What the window is doing with the project's packages, with no GPUI and no
//! package work in it: the window starts tasks and tells this what they
//! answered. `P` is the plan a review applies.

use std::collections::BTreeMap;

use package_manager::{Change, Incoming, Peek, Registry, ReleaseInfo};
use pulsar_project::package_plugins::Review;

/// One thing the person asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    Add,
    Remove(String),
    /// One package, or all of them.
    Update(Option<String>),
    Restore,
    CheckUpdates,
    /// Move a listed package to the version the person typed.
    ChangeVersion(String),
    /// Copy a sample of the package into the project.
    CopySample(String),
    /// Make a `path` package with this id in the project.
    New(String),
    /// Copy a downloaded package into the project to change it.
    EditInProject(String),
    /// Use the published package again in place of such a copy.
    ReturnToPublished(String),
    /// Read which packages the registry lists; with `now`, from GitHub even when
    /// that was done a moment ago.
    Browse {
        now: bool,
    },
    /// Read what the release in the add form says, downloading nothing else.
    Look,
    /// Work out what building a package's plugins would compile.
    ReviewCode(String),
    /// Allow what that review listed.
    AllowCode(String),
    /// Take that permission back.
    TakeBackCode(String),
    /// Read which releases a package has.
    Versions(VersionsOf),
}

/// The package whose releases are listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionsOf {
    /// `owner/repository`.
    pub repository: String,
    pub folder: Option<String>,
    pub id: String,
}

/// Which message heads a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    Refused,
    Fetch,
    Offline,
    Disk,
    Disagree,
    /// A game runs or a build is going.
    Playing,
    Building,
    /// The task ended without an answer.
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub kind: FailureKind,
    pub detail: String,
}

/// How a task ended when it did not do what was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    Cancelled,
    Failed(Failure),
}

impl From<package_manager::Error> for Stop {
    fn from(error: package_manager::Error) -> Self {
        use package_manager::Error as E;
        let kind = match &error {
            E::Cancelled => return Self::Cancelled,
            E::Refused(_) => FailureKind::Refused,
            E::Fetch(_) => FailureKind::Fetch,
            E::Offline(_) => FailureKind::Offline,
            E::Disk(_) => FailureKind::Disk,
            E::Disagree(_) => FailureKind::Disagree,
        };
        Self::Failed(Failure {
            kind,
            detail: error.to_string(),
        })
    }
}

/// What a plan would do, for the review.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preview {
    pub changes: Vec<Change>,
    pub incoming: Vec<Incoming>,
    pub download_bytes: u64,
    pub turn_on: Vec<String>,
    pub notes: Vec<String>,
    /// For a removal: the files that use what goes.
    pub used_by: Vec<String>,
    pub used_by_incomplete: bool,
    /// For a return to the published version: the files of the copy that it
    /// does not have as they are.
    pub lost: Vec<String>,
}

#[derive(Debug)]
pub enum Activity<P> {
    Idle,
    /// A task is planning, or applying a plan.
    Working {
        job: Job,
        token: u64,
        applying: bool,
        /// The last step the task named.
        step: Option<String>,
        cancelling: bool,
        /// The packages the applied plan changes.
        changed: Vec<String>,
    },
    /// Nothing changed yet: the person decides.
    Review {
        job: Job,
        preview: Preview,
        plan: P,
    },
    /// The person decides whether a package's native code may be built.
    Consent {
        review: Box<Review>,
    },
}

/// What the last job came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    Done,
    /// A sample was copied to this folder of the project.
    Copied(String),
    Cancelled,
    UpToDate,
    UpdatesFound(usize),
    /// An update that found nothing to move, and why when it said.
    NothingNewer(Vec<String>),
    Failed(Failure),
    /// This package's native code was allowed.
    Allowed(String),
    /// Its permission was taken back.
    TakenBack(String),
}

#[derive(Debug)]
pub struct Session<P> {
    pub activity: Activity<P>,
    pub notice: Option<Notice>,
    /// The newer release of each package, as last checked.
    pub updates: BTreeMap<String, String>,
    /// What the last look showed, until another job starts.
    pub peek: Option<Peek>,
    /// The releases last read, and of which package.
    pub versions: Option<(VersionsOf, Vec<ReleaseInfo>)>,
    /// The packages the registry lists, as last read.
    pub registry: Option<Registry>,
    next: u64,
}

impl<P> Default for Session<P> {
    fn default() -> Self {
        Self {
            activity: Activity::Idle,
            notice: None,
            updates: BTreeMap::new(),
            peek: None,
            versions: None,
            registry: None,
            next: 0,
        }
    }
}

/// A plan to apply now, with the token its task answers with.
pub type Apply<P> = Option<(u64, P)>;

impl<P> Session<P> {
    /// Drop everything said about the project that was open. The tokens go on,
    /// so what a task of that project still answers matches no later job.
    pub fn reset(&mut self) {
        *self = Self {
            next: self.next,
            ..Self::default()
        };
    }

    pub fn is_idle(&self) -> bool {
        matches!(self.activity, Activity::Idle)
    }

    /// Start `job`: the token its task answers with. `None` while another is
    /// running or waits for its review, since one change runs at a time.
    pub fn begin(&mut self, job: Job) -> Option<u64> {
        if !self.is_idle() {
            return None;
        }
        self.next += 1;
        self.notice = None;
        // The releases are read for the page that a look shows.
        if !matches!(job, Job::Versions(_)) {
            self.peek = None;
        }
        self.activity = Activity::Working {
            job,
            token: self.next,
            applying: false,
            step: None,
            cancelling: false,
            changed: Vec::new(),
        };
        Some(self.next)
    }

    /// Refuse to start, saying why.
    pub fn refuse(&mut self, failure: Failure) {
        self.notice = Some(Notice::Failed(failure));
    }

    pub fn progress(&mut self, from: u64, line: String) {
        if let Activity::Working { token, step, .. } = &mut self.activity {
            if *token == from {
                *step = Some(line);
            }
        }
    }

    /// The person pressed Cancel. A review is dropped at once; a task is
    /// waited for, and says whether it stopped in time.
    pub fn cancel(&mut self) {
        match &mut self.activity {
            Activity::Working { cancelling, .. } => *cancelling = true,
            Activity::Review { .. } | Activity::Consent { .. } => self.activity = Activity::Idle,
            Activity::Idle => {}
        }
    }

    /// Take the job of the task `from`, if that is the one running.
    fn finished(&mut self, from: u64) -> Option<(Job, bool, Vec<String>)> {
        match std::mem::replace(&mut self.activity, Activity::Idle) {
            Activity::Working {
                job,
                token,
                cancelling,
                changed,
                ..
            } if token == from => Some((job, cancelling, changed)),
            other => {
                self.activity = other;
                None
            }
        }
    }

    fn stopped(&mut self, stop: Stop) {
        self.notice = Some(match stop {
            Stop::Cancelled => Notice::Cancelled,
            Stop::Failed(failure) => Notice::Failed(failure),
        });
    }

    fn applying(&mut self, job: Job, changed: Vec<String>, plan: P) -> Apply<P> {
        self.next += 1;
        self.activity = Activity::Working {
            job,
            token: self.next,
            applying: true,
            step: None,
            cancelling: false,
            changed,
        };
        Some((self.next, plan))
    }

    /// The plan of the task `from` is ready. Returns it to be applied where no
    /// review is needed: a restore of what the two files already say.
    pub fn planned(&mut self, from: u64, result: Result<(Preview, P), Stop>) -> Apply<P> {
        let (job, cancelled, _) = self.finished(from)?;
        let (preview, plan) = match result {
            _ if cancelled => {
                self.stopped(Stop::Cancelled);
                return None;
            }
            Err(stop) => {
                self.stopped(stop);
                return None;
            }
            Ok(planned) => planned,
        };
        match job {
            // A note (a tag that moved) is read before anything is written.
            Job::Restore if preview.changes.is_empty() && preview.notes.is_empty() => {
                self.applying(job, Vec::new(), plan)
            }
            Job::Update(_) if preview.changes.is_empty() => {
                self.notice = Some(Notice::NothingNewer(preview.notes));
                None
            }
            _ => {
                self.activity = Activity::Review { job, preview, plan };
                None
            }
        }
    }

    /// The person confirmed the review.
    pub fn confirm(&mut self) -> Apply<P> {
        match std::mem::replace(&mut self.activity, Activity::Idle) {
            Activity::Review { job, preview, plan } => {
                let changed = preview.changes.into_iter().map(|c| c.id).collect();
                self.applying(job, changed, plan)
            }
            other => {
                self.activity = other;
                None
            }
        }
    }

    /// A plan was applied, or was not. A cancel that came too late leaves a
    /// success a success.
    pub fn applied(&mut self, from: u64, result: Result<(), Stop>) {
        let Some((_, _, changed)) = self.finished(from) else {
            return;
        };
        match result {
            Ok(()) => {
                for id in changed {
                    self.updates.remove(&id);
                }
                self.notice = Some(Notice::Done);
            }
            Err(stop) => self.stopped(stop),
        }
    }

    pub fn checked(&mut self, from: u64, result: Result<BTreeMap<String, String>, Stop>) {
        let Some((_, cancelled, _)) = self.finished(from) else {
            return;
        };
        match result {
            _ if cancelled => self.stopped(Stop::Cancelled),
            Ok(updates) => {
                self.notice = Some(match updates.len() {
                    0 => Notice::UpToDate,
                    count => Notice::UpdatesFound(count),
                });
                self.updates = updates;
            }
            Err(stop) => self.stopped(stop),
        }
    }

    /// A release was read, or was not.
    pub fn looked(&mut self, from: u64, result: Result<Peek, Stop>) {
        let Some((_, cancelled, _)) = self.finished(from) else {
            return;
        };
        match result {
            _ if cancelled => self.stopped(Stop::Cancelled),
            Ok(peek) => self.peek = Some(peek),
            Err(stop) => self.stopped(stop),
        }
    }

    /// The releases were read, or were not: then what was read before stays.
    pub fn versioned(&mut self, from: u64, result: Result<Vec<ReleaseInfo>, Stop>) {
        let Some((job, cancelled, _)) = self.finished(from) else {
            return;
        };
        match (job, result) {
            _ if cancelled => self.stopped(Stop::Cancelled),
            (Job::Versions(of), Ok(releases)) => self.versions = Some((of, releases)),
            (_, Ok(_)) => {}
            (_, Err(stop)) => self.stopped(stop),
        }
    }

    /// The registry was read, or was not: then what it said before stays.
    pub fn browsed(&mut self, from: u64, result: Result<Registry, Stop>) {
        let Some((_, cancelled, _)) = self.finished(from) else {
            return;
        };
        match result {
            _ if cancelled => self.stopped(Stop::Cancelled),
            Ok(registry) => self.registry = Some(registry),
            Err(stop) => self.stopped(stop),
        }
    }

    /// What a package would build was worked out, or could not be.
    pub fn reviewed(&mut self, from: u64, result: Result<Box<Review>, Stop>) {
        let Some((_, cancelled, _)) = self.finished(from) else {
            return;
        };
        match result {
            _ if cancelled => self.stopped(Stop::Cancelled),
            Ok(review) => self.activity = Activity::Consent { review },
            Err(stop) => self.stopped(stop),
        }
    }

    /// The person allowed what is shown. Returns it with the token its task
    /// answers with; `None` when no review is shown.
    pub fn allow(&mut self) -> Option<(u64, Box<Review>)> {
        match std::mem::replace(&mut self.activity, Activity::Idle) {
            Activity::Consent { review } => {
                self.next += 1;
                self.activity = Activity::Working {
                    job: Job::AllowCode(review.package.clone()),
                    token: self.next,
                    applying: true,
                    step: None,
                    cancelling: false,
                    changed: Vec::new(),
                };
                Some((self.next, review))
            }
            other => {
                self.activity = other;
                None
            }
        }
    }

    /// The permission was stored or taken back, or that failed, or the game
    /// still cannot include the package.
    pub fn allowed(&mut self, from: u64, result: Result<(), Stop>) {
        let Some((job, _, _)) = self.finished(from) else {
            return;
        };
        match (result, job) {
            (Ok(()), Job::AllowCode(id)) => self.notice = Some(Notice::Allowed(id)),
            (Ok(()), Job::TakeBackCode(id)) => self.notice = Some(Notice::TakenBack(id)),
            (Ok(()), _) => {}
            (Err(stop), _) => self.stopped(stop),
        }
    }

    /// A sample was copied, or was not. Like [`Self::applied`], a cancel that
    /// came too late leaves a success a success.
    pub fn copied(&mut self, from: u64, result: Result<String, Stop>) {
        if self.finished(from).is_none() {
            return;
        }
        match result {
            Ok(folder) => self.notice = Some(Notice::Copied(folder)),
            Err(stop) => self.stopped(stop),
        }
    }

    /// The task `from` ended without an answer: cancelled before it ran, or
    /// it panicked.
    pub fn dropped(&mut self, from: u64) {
        let Some((_, cancelled, _)) = self.finished(from) else {
            return;
        };
        self.stopped(if cancelled {
            Stop::Cancelled
        } else {
            Stop::Failed(Failure {
                kind: FailureKind::Stopped,
                detail: String::new(),
            })
        });
    }
}

/// A size a person reads.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_project::package_plugins::Origin;

    fn change(id: &str) -> Change {
        Change {
            id: id.into(),
            from: None,
            to: Some("1.0.0".into()),
        }
    }

    fn preview(changes: &[&str]) -> Preview {
        Preview {
            changes: changes.iter().map(|id| change(id)).collect(),
            ..Preview::default()
        }
    }

    fn failed(kind: FailureKind) -> Stop {
        Stop::Failed(Failure {
            kind,
            detail: "why".into(),
        })
    }

    #[test]
    fn code_is_allowed_only_from_a_shown_review() {
        let review = || {
            Box::new(Review {
                package: "a".into(),
                version: "1.0.0".into(),
                origin: Origin {
                    github: "acme/a".into(),
                    commit: "c".into(),
                },
                sha256: "s".into(),
                before: None,
                plugins: Vec::new(),
                crates: Default::default(),
                editor_crates: Default::default(),
                external: Vec::new(),
                engine: None,
                other_engine: false,
            })
        };
        let mut session: Session<u8> = Session::default();
        assert!(session.allow().is_none(), "nothing was shown");
        let token = session.begin(Job::ReviewCode("a".into())).unwrap();
        assert!(session.allow().is_none(), "still reading");
        session.reviewed(token, Ok(review()));
        assert_eq!(session.begin(Job::Restore), None, "one at a time");
        session.cancel();
        assert!(session.allow().is_none(), "not now");

        let token = session.begin(Job::ReviewCode("a".into())).unwrap();
        session.cancel();
        session.reviewed(token, Ok(review()));
        assert!(session.allow().is_none(), "cancelled while reading");

        let token = session.begin(Job::ReviewCode("a".into())).unwrap();
        session.reviewed(token, Ok(review()));
        let (token, shown) = session.allow().unwrap();
        assert_eq!(shown, review());
        session.allowed(token, Ok(()));
        assert_eq!(session.notice, Some(Notice::Allowed("a".into())));

        let token = session.begin(Job::TakeBackCode("a".into())).unwrap();
        session.allowed(token, Ok(()));
        assert_eq!(session.notice, Some(Notice::TakenBack("a".into())));
    }

    #[test]
    fn nothing_is_applied_before_the_review_is_confirmed() {
        let mut session: Session<u8> = Session::default();
        let token = session.begin(Job::Add).unwrap();
        assert_eq!(session.begin(Job::Restore), None, "one at a time");
        assert_eq!(session.planned(token, Ok((preview(&["a"]), 7))), None);
        assert!(matches!(session.activity, Activity::Review { .. }));
        assert_eq!(session.begin(Job::CheckUpdates), None);
        let (applying, plan) = session.confirm().unwrap();
        assert_eq!(plan, 7);
        session.applied(applying, Ok(()));
        assert!(session.is_idle());
        assert_eq!(session.notice, Some(Notice::Done));
    }

    #[test]
    fn a_restore_of_what_the_files_say_needs_no_review_and_another_does() {
        let mut session: Session<u8> = Session::default();
        let token = session.begin(Job::Restore).unwrap();
        let (applying, _) = session.planned(token, Ok((preview(&[]), 1))).unwrap();
        session.applied(applying, Err(failed(FailureKind::Fetch)));
        assert!(matches!(session.notice, Some(Notice::Failed(_))));

        let token = session.begin(Job::Restore).unwrap();
        assert_eq!(session.planned(token, Ok((preview(&["a"]), 1))), None);
        assert!(matches!(session.activity, Activity::Review { .. }));
        session.cancel();

        let token = session.begin(Job::Restore).unwrap();
        let noted = Preview {
            notes: vec!["a tag moved".into()],
            ..preview(&[])
        };
        assert_eq!(session.planned(token, Ok((noted, 1))), None);
        assert!(matches!(session.activity, Activity::Review { .. }));
    }

    #[test]
    fn cancel_drops_a_review_and_a_plan_that_comes_in_late() {
        let mut session: Session<u8> = Session::default();
        let token = session.begin(Job::Add).unwrap();
        session.cancel();
        assert!(!session.is_idle(), "the task is waited for");
        assert_eq!(session.planned(token, Ok((preview(&["a"]), 1))), None);
        assert_eq!(session.notice, Some(Notice::Cancelled));

        let token = session.begin(Job::Add).unwrap();
        session.planned(token, Ok((preview(&["a"]), 1)));
        session.cancel();
        assert!(session.is_idle());
        assert_eq!(session.confirm(), None);
    }

    #[test]
    fn a_cancel_that_came_too_late_reports_what_happened() {
        let mut session: Session<u8> = Session::default();
        let token = session.begin(Job::Remove("a".into())).unwrap();
        session.planned(token, Ok((preview(&["a"]), 1)));
        let (applying, _) = session.confirm().unwrap();
        session.cancel();
        session.applied(applying, Ok(()));
        assert_eq!(session.notice, Some(Notice::Done));
    }

    #[test]
    fn answers_of_an_older_task_are_ignored() {
        let mut session: Session<u8> = Session::default();
        let old = session.begin(Job::Add).unwrap();
        session.dropped(old);
        assert!(matches!(
            session.notice,
            Some(Notice::Failed(Failure {
                kind: FailureKind::Stopped,
                ..
            }))
        ));
        let new = session.begin(Job::Add).unwrap();
        session.progress(old, "old".into());
        assert_eq!(session.planned(old, Ok((preview(&["a"]), 1))), None);
        session.dropped(old);
        assert!(matches!(
            session.activity,
            Activity::Working { token, step: None, .. } if token == new
        ));
    }

    #[test]
    fn a_task_of_the_project_before_answers_no_job_of_this_one() {
        let mut session: Session<u8> = Session::default();
        let old = session.begin(Job::Add).unwrap();
        session.reset();
        let new = session.begin(Job::Add).unwrap();
        assert_eq!(session.planned(old, Ok((preview(&["a"]), 1))), None);
        session.dropped(old);
        assert!(matches!(
            session.activity,
            Activity::Working { token, .. } if token == new
        ));
    }

    #[test]
    fn updates_are_kept_until_applied_and_an_empty_one_says_so() {
        let mut session: Session<u8> = Session::default();
        let token = session.begin(Job::CheckUpdates).unwrap();
        let found = BTreeMap::from([("a".into(), "1.1.0".into()), ("b".into(), "2.0.0".into())]);
        session.checked(token, Ok(found));
        assert_eq!(session.notice, Some(Notice::UpdatesFound(2)));

        let token = session.begin(Job::Update(Some("a".into()))).unwrap();
        session.planned(token, Ok((preview(&["a"]), 1)));
        let (applying, _) = session.confirm().unwrap();
        session.applied(applying, Ok(()));
        assert_eq!(session.updates.keys().collect::<Vec<_>>(), ["b"]);

        let token = session.begin(Job::Update(None)).unwrap();
        assert_eq!(session.planned(token, Ok((preview(&[]), 1))), None);
        assert_eq!(session.notice, Some(Notice::NothingNewer(Vec::new())));
    }

    #[test]
    fn a_look_is_kept_until_another_job_starts() {
        let mut session: Session<u8> = Session::default();
        let token = session.begin(Job::Look).unwrap();
        let peek = Peek {
            id: "a".into(),
            name: "A".into(),
            version: "1.0.0".into(),
            source: "o/r".into(),
            repository: "o/r".into(),
            folder: None,
            plugin_files: None,
            commit: "c".into(),
            description: String::new(),
            license: String::new(),
            newer_engine: None,
            requires: Vec::new(),
            dependencies: Vec::new(),
            has_code: false,
            readme: None,
            readme_cut: false,
            notes: Vec::new(),
        };
        session.looked(token, Ok(peek.clone()));
        assert!(session.is_idle());
        assert_eq!(session.peek, Some(peek));
        session.begin(Job::Add).unwrap();
        assert_eq!(session.peek, None);
    }

    #[test]
    fn a_registry_that_cannot_be_read_again_stays_as_it_was() {
        let mut session: Session<u8> = Session::default();
        let token = session.begin(Job::Browse { now: false }).unwrap();
        session.browsed(token, Ok(Registry::default()));
        assert!(session.is_idle() && session.notice.is_none());
        let token = session.begin(Job::Browse { now: true }).unwrap();
        session.browsed(token, Err(failed(FailureKind::Fetch)));
        assert_eq!(session.registry, Some(Registry::default()));
        assert!(matches!(session.notice, Some(Notice::Failed(_))));
        session.reset();
        assert_eq!(session.registry, None);
    }

    #[test]
    fn a_copied_sample_names_its_folder() {
        let mut session: Session<u8> = Session::default();
        let token = session.begin(Job::CopySample("a".into())).unwrap();
        session.copied(token, Ok("samples/a/hall".into()));
        assert_eq!(
            session.notice,
            Some(Notice::Copied("samples/a/hall".into()))
        );
        assert!(session.is_idle());
    }

    #[test]
    fn a_change_in_the_project_is_applied_without_a_review() {
        let mut session: Session<u8> = Session::default();
        let token = session.begin(Job::New("me.kit".into())).unwrap();
        session.applied(token, Ok(()));
        assert_eq!(session.notice, Some(Notice::Done));
        assert!(session.is_idle());
    }

    #[test]
    fn a_size_reads_in_the_unit_that_fits() {
        assert_eq!(size(3), "3 B");
        assert_eq!(size(1536), "1.5 KB");
        assert_eq!(size(18 * 1024 * 1024), "18.0 MB");
    }
}
