//! What a finding says.

use crate::Message;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

/// Which tab of the Problems panel a finding belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    /// Code and scripts: compile errors, script runtime errors, class rules.
    Code,
    /// Performance: budgets that are full, frames that are slow, work the
    /// renderer refuses or drops.
    Performance,
    /// The project's health: plugins, imports, levels, pipelines, shaders.
    Project,
    /// The editor itself: stalled tasks, an unresponsive UI thread.
    Editor,
}

impl Category {
    pub const ALL: [Category; 4] = [Self::Code, Self::Performance, Self::Project, Self::Editor];

    pub fn label(self) -> &'static str {
        match self {
            Self::Code => "Code",
            Self::Performance => "Performance",
            Self::Project => "Project",
            Self::Editor => "Editor",
        }
    }
}

/// How much a finding matters. For a performance finding this is its
/// impact: `Error` costs the frame visibly or drops content, `Warning`
/// costs quality or headroom, `Info` is advice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warning => "Warning",
            Self::Info => "Info",
        }
    }
}

/// Which settings window a setting is edited in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsWindow {
    Project,
    Editor,
}

/// Where a finding is.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum Location {
    /// Nowhere in particular (the frame, the project as a whole).
    #[default]
    None,
    /// A source file, at a 1-based line and column (0: the whole file).
    File {
        path: PathBuf,
        line: usize,
        column: usize,
    },
    /// An asset file of the project.
    Asset(PathBuf),
    /// A scene object, by its id.
    Object { id: String },
    /// A setting.
    Setting {
        window: SettingsWindow,
        namespace: String,
        owner: String,
        key: String,
    },
}

/// What a finding's button does. The panel carries it out.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// Open a file at a line and column.
    OpenFile {
        path: PathBuf,
        line: usize,
        column: usize,
    },
    /// Open a settings window on the page of `owner` (`page`: a page title,
    /// such as a plugin's name, when the owner alone does not name it).
    OpenSettings {
        window: SettingsWindow,
        page: Option<String>,
    },
    /// Open an editor window by its registered name (`"TasksWindow"`).
    OpenWindow { name: &'static str },
    /// Something only the publisher knows how to do.
    Run(Callback),
}

/// What [`Action::Run`] calls, on the UI thread. It must only hand the work
/// over (send on a channel), not do it. Two are equal when their `id`s are, so
/// the id says everything the closure does: a republish with the same id keeps
/// the closure published first.
#[derive(Clone)]
pub struct Callback {
    id: String,
    run: Arc<dyn Fn() + Send + Sync>,
}

impl Callback {
    pub fn new(id: impl Into<String>, run: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            id: id.into(),
            run: Arc::new(run),
        }
    }

    pub fn run(&self) {
        (self.run)()
    }
}

impl fmt::Debug for Callback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Callback").field(&self.id).finish()
    }
}

impl PartialEq for Callback {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for Callback {}

impl Hash for Callback {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

/// A labelled [`Action`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FindingAction {
    /// In English.
    pub label: String,
    /// The label as a translatable message ([`FindingAction::shown_label`]).
    pub label_message: Option<Message>,
    pub action: Action,
}

impl FindingAction {
    pub fn new(label: impl Into<String>, action: Action) -> Self {
        Self {
            label: label.into(),
            label_message: None,
            action,
        }
    }
}

/// One finding.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Finding {
    /// Stable within its source across republishes (what a dismissal and
    /// the selection remember): derive it from what the finding is about,
    /// never from a count or a time.
    pub key: String,
    pub category: Category,
    pub severity: Severity,
    /// One line: what is wrong, in English.
    pub title: String,
    /// The title as a translatable message ([`Finding::shown_title`]).
    pub title_message: Option<Message>,
    /// Why it matters and what to do, shown when the row is expanded.
    pub detail: String,
    /// The detail as a translatable message ([`Finding::shown_detail`]).
    pub detail_message: Option<Message>,
    /// What the finding is about, as the panel groups by it (a file, an
    /// asset, a plugin, a render pass). `None`: grouped under its source.
    pub subject: Option<String>,
    pub location: Location,
    /// A short measured value shown at the row's end (`"2.1 ms"`,
    /// `"312 / 256"`).
    pub metric: Option<String>,
    pub actions: Vec<FindingAction>,
}

impl Finding {
    /// A finding with a key, category, severity and title; the rest empty.
    pub fn new(
        key: impl Into<String>,
        category: Category,
        severity: Severity,
        title: impl Into<String>,
    ) -> Self {
        Self {
            key: key.into(),
            category,
            severity,
            title: title.into(),
            title_message: None,
            detail: String::new(),
            detail_message: None,
            subject: None,
            location: Location::None,
            metric: None,
            actions: Vec::new(),
        }
    }

    /// A finding whose title an editor can translate.
    pub fn said(
        key: impl Into<String>,
        category: Category,
        severity: Severity,
        title: Message,
    ) -> Self {
        let mut finding = Self::new(key, category, severity, title.english());
        finding.title_message = Some(title);
        finding
    }

    /// The detail as a message an editor can translate.
    pub fn detail_said(mut self, detail: Message) -> Self {
        self.detail = detail.english();
        self.detail_message = Some(detail);
        self
    }

    /// A button whose label an editor can translate.
    pub fn action_said(mut self, label: Message, action: Action) -> Self {
        let mut button = FindingAction::new(label.english(), action);
        button.label_message = Some(label);
        self.actions.push(button);
        self
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    pub fn subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = Some(subject.into());
        self
    }

    pub fn location(mut self, location: Location) -> Self {
        self.location = location;
        self
    }

    pub fn metric(mut self, metric: impl Into<String>) -> Self {
        self.metric = Some(metric.into());
        self
    }

    pub fn action(mut self, label: impl Into<String>, action: Action) -> Self {
        self.actions.push(FindingAction::new(label, action));
        self
    }
}
