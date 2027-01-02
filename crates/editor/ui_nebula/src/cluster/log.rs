//! The cluster's log: what started, ended, failed and stayed here, newest
//! first; the output of a build; and all that is known of a compile that went
//! wrong.

use gpui::prelude::FluentBuilder;
use gpui::*;
use pulsar_nebula::proto::BuildId;
use ui::button::{Button, ButtonVariants as _};
use ui::input::{InputEvent, InputState, TextInput};
use ui::{
    h_flex, v_flex, ActiveTheme as _, IconName, Selectable as _, Sizable as _, StyledExt as _,
};
use ui_common::chrome::{self, Severity};
use ui_common::tokens;

use super::model::{exit_of, readable, reason_for, reason_of, Data, Fate, Place, Trouble, SECOND};
use super::parts::{card, d, hex, missing, page, quiet, tones, HERE};
use super::time::{clock, dur};
use super::{ClusterView, Tab};
use crate::view::style::mix;

/// The most lines that are listed.
const LISTED: usize = 600;

/// Which lines the log lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    All,
    Failed,
    RunAgain,
    KeptHere,
    Running,
}

const LEVELS: [(Level, &str); 5] = [
    (Level::All, "All"),
    (Level::Failed, "Failed"),
    (Level::RunAgain, "Run again"),
    (Level::KeptHere, "Kept here"),
    (Level::Running, "Running"),
];

/// What the log shows above its lines.
#[derive(Clone, Debug, PartialEq)]
pub enum Opened {
    Nothing,
    Output(BuildId),
    /// By its key.
    Trouble(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Opens {
    Output(BuildId),
    Trouble(String),
}

#[derive(Clone, Debug)]
struct Line {
    at_ns: u64,
    level: Level,
    word: &'static str,
    source: String,
    text: String,
    opens: Option<Opens>,
}

/// The lines of the log, newest first, as far as they are listed. `needle` is
/// in lower case.
fn lines(data: &Data, level: Level, needle: &str) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    for happened in &data.happened {
        let (level, word) = match happened.severity {
            Severity::Error => (Level::Failed, "failed"),
            Severity::Warning => (Level::RunAgain, "redone"),
            Severity::Info | Severity::Success => (Level::Running, "info"),
        };
        out.push(Line {
            at_ns: happened.at_ns,
            level,
            word,
            source: "cluster".to_owned(),
            text: happened.text.clone(),
            opens: None,
        });
    }
    for job in &data.jobs {
        let opens = job.build.map(Opens::Output);
        let line = match (job.place, job.end_ns) {
            (Place::Cache, _) => Line {
                at_ns: job.end(0),
                level: Level::All,
                word: "done",
                source: "cache".to_owned(),
                text: format!("{} came from the cache", job.unit()),
                opens,
            },
            (Place::Here, Some(end)) if !job.redo => {
                let took = dur(end.saturating_sub(job.start_ns));
                let code = job.kept.as_ref().map_or("", |kept| &kept.code);
                let why = match &job.kept {
                    Some(_) if code == "probe" => ", where failing is an answer".to_owned(),
                    Some(kept) if kept.why != kept.code => format!(": {}", kept.why),
                    _ => String::new(),
                };
                Line {
                    at_ns: end,
                    level: Level::KeptHere,
                    word: "here",
                    source: "this machine".to_owned(),
                    text: format!("{} in {took}. {}{why}", job.unit(), reason_of(code)),
                    opens: None,
                }
            }
            (Place::Here, Some(_)) => continue,
            // A failed compile is listed once, below, with all its runs.
            _ if job.fate.is_some() => continue,
            (_, None) => Line {
                at_ns: job.start_ns,
                level: Level::Running,
                word: "info",
                source: job.machine.clone(),
                text: format!("{} started on {}", job.unit(), data.lane_name(job)),
                opens: None,
            },
            (_, Some(end)) => Line {
                at_ns: end,
                level: Level::All,
                word: "done",
                source: job.machine.clone(),
                text: format!(
                    "{} compiled in {}",
                    job.unit(),
                    dur(end.saturating_sub(job.start_ns))
                ),
                opens,
            },
        };
        out.push(line);
    }
    for trouble in &data.troubles {
        let (level, word) = match trouble.fate {
            Fate::Failed => (Level::Failed, "failed"),
            Fate::Redone => (Level::RunAgain, "redone"),
            Fate::Again => (Level::RunAgain, "again"),
        };
        let machine = trouble.runs.last().map(|at| data.jobs[*at].machine.clone());
        out.push(Line {
            at_ns: trouble.at_ns,
            level,
            word,
            source: machine.unwrap_or_else(|| {
                let sent = !trouble.sent.is_empty();
                if sent { "cluster" } else { "this machine" }.to_owned()
            }),
            text: ClusterView::said_of(data, trouble),
            opens: Some(Opens::Trouble(trouble.key.clone())),
        });
    }
    out.retain(|line| {
        (level == Level::All || line.level == level)
            && (needle.is_empty()
                || format!("{} {}", line.text, line.source)
                    .to_lowercase()
                    .contains(needle))
    });
    out.sort_by_key(|line| std::cmp::Reverse(line.at_ns));
    out.truncate(LISTED);
    out
}

impl ClusterView {
    /// Show the output of a build in the log.
    pub(super) fn open_output(&mut self, build: BuildId, cx: &mut Context<Self>) {
        self.wants.output = Some(build);
        self.opened = Opened::Output(build);
        self.show_tab(Tab::Log, cx);
    }

    /// Show everything that is known of a compile that went wrong.
    pub(super) fn open_trouble(&mut self, key: String, cx: &mut Context<Self>) {
        self.wants.output = None;
        self.opened = Opened::Trouble(key);
        self.show_tab(Tab::Log, cx);
    }

    fn close_opened(&mut self, cx: &mut Context<Self>) {
        self.wants.output = None;
        self.opened = Opened::Nothing;
        cx.notify();
    }

    fn close_button(cx: &mut Context<Self>) -> Button {
        Button::new("nebula-log-close")
            .small()
            .outline()
            .label("Close")
            .on_click(cx.listener(|view, _, _, cx| view.close_opened(cx)))
    }

    /// The field that the log is filtered by, made when it is first shown.
    fn filter(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some((field, _)) = &self.filter {
            return field.clone();
        }
        let field =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter by crate or machine"));
        let changed = cx.subscribe(&field, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.filter = Some((field.clone(), changed));
        field
    }

    pub(super) fn log(
        &mut self,
        data: &Data,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let field = self.filter(window, cx);
        let needle = field.read(cx).value().to_lowercase();
        let levels = LEVELS.map(|(level, title)| {
            Button::new(title)
                .small()
                .ghost()
                .selected(self.level == level)
                .label(title)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.level = level;
                    view.close_opened(cx);
                }))
        });
        let head = chrome::header(cx)
            .px(d(12.0))
            .children(levels)
            .child(chrome::divider(cx))
            .child(div().w(d(280.0)).child(TextInput::new(&field).small()));
        let opened = match self.opened.clone() {
            Opened::Nothing => None,
            Opened::Output(build) => Some(self.output(data, build, cx)),
            Opened::Trouble(key) => data.trouble(&key).map(|t| Self::record(data, t, cx)),
        };
        let opened = opened.map(|opened| div().w_full().p(d(12.0)).child(opened));
        let lines = lines(data, self.level, &needle);
        let tone = tones(cx);
        let even = cx.theme().list_even;
        let list = if lines.is_empty() {
            chrome::empty_state(
                IconName::Info,
                "Nothing to show",
                "What starts, finishes and fails is listed here, newest first.",
                cx,
            )
            .into_any_element()
        } else {
            let rows = lines.into_iter().enumerate().map(|(at, line)| {
                let color = match (line.level, line.word) {
                    (Level::Failed, _) => tone.bad,
                    (Level::RunAgain, _) => tone.warn,
                    (Level::KeptHere, _) => hex(HERE),
                    (Level::Running, _) => tone.info,
                    (Level::All, _) => tone.good,
                };
                let loud = matches!(line.level, Level::Failed | Level::RunAgain);
                let column = |wide: f32| div().flex_none().w(d(wide)).truncate();
                h_flex()
                    .id(("nebula-log-line", at))
                    .w_full()
                    .items_start()
                    .gap(d(8.0))
                    .px(d(12.0))
                    .when(at % 2 == 1, |el| el.bg(even))
                    .child(column(70.0).text_color(tone.muted).child(clock(line.at_ns)))
                    .child(
                        column(42.0)
                            .text_color(color)
                            .child(line.word.to_uppercase()),
                    )
                    .child(column(130.0).text_color(tone.muted).child(line.source))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(loud, |el| el.text_color(color))
                            .child(line.text),
                    )
                    .when_some(line.opens, |el, opens| {
                        el.cursor_pointer()
                            .hover(move |s| s.bg(tone.hover))
                            .on_click(cx.listener(move |view, _, _, cx| match opens.clone() {
                                Opens::Output(build) => view.open_output(build, cx),
                                Opens::Trouble(key) => view.open_trouble(key, cx),
                            }))
                    })
            });
            v_flex()
                .w_full()
                .text_xs()
                .line_height(d(18.0))
                .font_family(tokens::MONO)
                .children(rows.collect::<Vec<_>>())
                .into_any_element()
        };
        let body = v_flex().w_full().children(opened).child(list);
        v_flex()
            .size_full()
            .child(head)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(page("nebula-cluster-log", body)),
            )
            .into_any_element()
    }

    /// The lines that the jobs of a build wrote.
    fn output(&self, data: &Data, build: BuildId, cx: &mut Context<Self>) -> Div {
        let tone = tones(cx);
        let even = cx.theme().list_even;
        let label = data.builds.iter().find(|b| b.summary.build == build);
        let label = label.map_or_else(|| build.to_string(), |b| b.summary.label.clone());
        let body = card(format!("Output of {label}"), Self::close_button(cx), cx);
        let output = Some(&data.output).filter(|output| output.build == Some(build));
        if let Some(why) = output.and_then(|output| output.error.as_ref()) {
            return body.child(div().h(d(132.0)).child(chrome::empty_state(
                IconName::Info,
                "The output cannot be read",
                why.clone(),
                cx,
            )));
        }
        let Some(lines) = output.and_then(|output| output.lines.as_ref()) else {
            return body.child(quiet("Reading…", cx));
        };
        if lines.is_empty() {
            return body.child(quiet("Its jobs wrote no lines.", cx));
        }
        let rows = lines.iter().enumerate().map(|(at, (title, text))| {
            h_flex()
                .w_full()
                .items_start()
                .gap(d(8.0))
                .px(d(12.0))
                .when(at % 2 == 1, |el| el.bg(even))
                .child(
                    div()
                        .flex_none()
                        .w(d(200.0))
                        .truncate()
                        .text_color(tone.muted)
                        .child(title.clone()),
                )
                .child(div().flex_1().min_w_0().child(text.clone()))
        });
        body.child(
            v_flex()
                .text_xs()
                .line_height(d(18.0))
                .font_family(tokens::MONO)
                .children(rows),
        )
    }

    /// Everything that is known of a compile that went wrong.
    fn record(data: &Data, trouble: &Trouble, cx: &mut Context<Self>) -> Div {
        let close = Self::close_button(cx);
        let tone = tones(cx);
        let radius = cx.theme().radius;
        let fact = |name: &'static str, value: Div| {
            h_flex()
                .items_start()
                .gap(d(16.0))
                .child(
                    div()
                        .flex_none()
                        .w(d(150.0))
                        .text_color(tone.muted)
                        .child(name),
                )
                .child(value.flex_1().min_w_0())
        };
        let part = |title: String| {
            v_flex()
                .gap(d(6.0))
                .child(div().font_semibold().child(title))
        };
        let wrote = |text: String, quiet: bool| {
            div()
                .w_full()
                .px(d(10.0))
                .py(d(8.0))
                .rounded(radius)
                .border_1()
                .border_color(tone.border)
                .bg(tone.surface)
                .text_xs()
                .line_height(d(17.0))
                .font_family(tokens::MONO)
                .when(quiet, |el| el.text_color(tone.muted))
                .child(text)
        };
        let say = |text: String| div().child(text);
        let mut facts = v_flex()
            .gap(d(4.0))
            .child(fact("What happened", say(data.verdict(trouble))));
        let mut said = None;
        let line = trouble.line.as_ref();
        // A run that was given up is no failed compile, so nebula-rustc says
        // nothing of it.
        if let Some(line) = line.filter(|_| !trouble.sent.is_empty()) {
            let told = part("What nebula-rustc said".to_owned());
            said = Some(told.child(wrote(readable(&line.why), false)));
        } else if trouble.fate != Fate::Again {
            let code = line.and_then(|line| {
                let told = exit_of(&line.why).map(str::to_owned);
                told.or_else(|| line.exit.filter(|_| !line.here).map(|e| e.to_string()))
            });
            facts = facts.child(fact(
                "Exit code",
                match code {
                    Some(code) => say(format!("{code}, from rustc on the agent")),
                    None => missing("None reported: rustc gave no code for it", cx),
                },
            ));
            facts = facts.child(fact(
                "Compiled on this machine",
                match line {
                    Some(line) if line.here => {
                        let exit = line.exit.map(|exit| format!(" (exit {exit})"));
                        say(format!(
                            "Yes, done {} after the first try{}",
                            dur(line.end_ns - line.start_ns),
                            exit.unwrap_or_default()
                        ))
                    }
                    Some(_) => say("No".to_owned()),
                    None => missing("Not told yet", cx),
                },
            ));
            let told = part("What nebula-rustc said".to_owned());
            said = Some(match line {
                Some(line) => told.child(wrote(readable(&line.why), false)).when(
                    exit_of(&line.why).is_some(),
                    |el| {
                        el.child(missing(
                            "nebula-rustc keeps the errors, cut short, not all the compiler wrote.",
                            cx,
                        ))
                    },
                ),
                None if data.compiles.is_empty() => told.child(missing(
                    "Nothing: no report was given, and this cluster keeps no notes.",
                    cx,
                )),
                None => told.child(missing("Nothing yet.", cx)),
            });
        }
        let count = trouble.runs.len();
        let runs = trouble.runs.iter().enumerate().map(|(i, at)| {
            let job = &data.jobs[*at];
            let title = format!(
                "Run {} of {count}: {} · {} · {} from {}",
                i + 1,
                job.machine,
                data.lane_name(job),
                dur(job.took(job.start_ns + SECOND)),
                clock(job.start_ns)
            );
            let lines = job.told.as_ref().map_or(&[][..], |told| &told.lines);
            let asked = job.told.is_some() || !job.failed;
            part(title)
                .child(wrote(reason_for(job), false))
                .when(!lines.is_empty(), |el| {
                    el.child(wrote(lines.join("\n"), true))
                })
                .when(lines.is_empty() && asked, |el| {
                    el.child(missing("No lines of this run are kept.", cx))
                })
        });
        let edge = if trouble.fate == Fate::Failed {
            tone.bad
        } else {
            tone.warn
        };
        card(trouble.unit.clone(), close, cx)
            .border_color(mix(tone.background, edge, 0.55))
            .child(
                v_flex()
                    .p(d(12.0))
                    .gap(d(12.0))
                    .text_sm()
                    .child(facts)
                    .children(said)
                    .children(runs)
                    .when(count == 0, |el| {
                        el.child(
                            part("Runs".to_owned())
                                .child(missing("No run of it is in the lane history.", cx)),
                        )
                    }),
            )
    }
}
