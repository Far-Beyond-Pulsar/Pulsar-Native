//! The configurator's cluster section: what of a build runs on the build
//! cluster, and what happens when the cluster cannot take it. Only settings
//! that act on the choice made above them are shown.

use engine_state::build_config::{BuildConfiguration, BuildPolicy, Fallback, Place, StepPlace};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, IntoElement, ParentElement as _, SharedString,
    Styled as _, Subscription, Window, div, px,
};
use rust_i18n::t;
use ui::button::Button;
use ui::input::{InputEvent, InputState, NumberInput, NumberInputEvent, StepAction, TextInput};
use ui::switch::Switch;
use ui::{Disableable as _, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use ui_common::chrome;
use ui_common::menu::OpenEditorSettingsPage;

use super::form::{choice_card, labeled, section};
use super::{BuildConfiguratorWindow, Palette};

/// A number of the policy. Its texts are `Build.Cluster.<key>.Label` and
/// `.Hint`.
struct Number {
    key: &'static str,
    of: fn(&mut BuildPolicy) -> &mut u32,
    min: u32,
    max: u32,
    step: u32,
    /// Whether the number acts on anything.
    shown: fn(&BuildPolicy) -> bool,
}

const NUMBERS: [Number; 5] = [
    Number {
        key: "WaitMinutes",
        of: |p| &mut p.wait_minutes,
        min: 1,
        max: 24 * 60,
        step: 1,
        shown: sends_any,
    },
    Number {
        key: "Tries",
        of: |p| &mut p.tries,
        min: 1,
        max: 20,
        step: 1,
        shown: sends_any,
    },
    Number {
        key: "Jobs",
        of: |p| &mut p.jobs,
        min: 0,
        max: 1024,
        step: 1,
        shown: BuildPolicy::compiles_away,
    },
    Number {
        key: "MaxInputMb",
        of: |p| &mut p.max_input_mb,
        min: 1,
        max: 64 * 1024,
        step: 256,
        shown: BuildPolicy::compiles_away,
    },
    Number {
        key: "MinSourceKb",
        of: |p| &mut p.min_source_kb,
        min: 0,
        max: 64 * 1024,
        step: 16,
        shown: BuildPolicy::compiles_away,
    },
];

/// A step of [`Place::Mixed`], named by `Build.Cluster.Step.<key>`.
struct StepChoice {
    key: &'static str,
    of: fn(&mut BuildPolicy) -> &mut StepPlace,
}

const STEPS: [StepChoice; 4] = [
    StepChoice {
        key: "Compile",
        of: |p| &mut p.compile,
    },
    StepChoice {
        key: LINK,
        of: |p| &mut p.link,
    },
    StepChoice {
        key: "Cook",
        of: |p| &mut p.cook,
    },
    StepChoice {
        key: "Pack",
        of: |p| &mut p.pack,
    },
];

const LINK: &str = "Link";

/// Named by `Build.Cluster.Priority.<key>`.
const PRIORITIES: [(&str, i32); 3] = [("Low", -10), ("Normal", 0), ("High", 10)];

/// Machine names typed with commas between them.
pub(super) fn machines(typed: &str) -> Vec<String> {
    let names = typed.split(',').map(str::trim);
    names
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

fn sends_any(policy: &BuildPolicy) -> bool {
    policy.compiles_away() || policy.cooks_away() || policy.packs_away()
}

fn text(key: &str) -> String {
    t!(format!("Build.Cluster.{key}")).to_string()
}

impl Number {
    fn read(&self, policy: &BuildPolicy) -> u32 {
        *(self.of)(&mut policy.clone())
    }

    fn stepped(&self, from: u32, action: StepAction) -> u32 {
        match action {
            StepAction::Increment => from.saturating_add(self.step),
            StepAction::Decrement => from.saturating_sub(self.step),
        }
        .clamp(self.min, self.max)
    }
}

/// The inputs of [`NUMBERS`] and what listens to them.
pub(super) fn inputs(
    window: &mut Window,
    cx: &mut Context<BuildConfiguratorWindow>,
) -> (Vec<Entity<InputState>>, Vec<Subscription>) {
    let mut subscriptions = Vec::new();
    let inputs = NUMBERS.iter().enumerate().map(|(at, number)| {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .validate(|text, _| text.is_empty() || text.parse::<u32>().is_ok())
        });
        subscriptions.push(cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if let Ok(typed) = input.read(cx).value().parse::<u32>() {
                        this.set_number(number, typed.clamp(number.min, number.max), cx);
                    }
                }
                // What was typed may be empty or out of range.
                InputEvent::Blur => this.show_number(at, window, cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &input,
            window,
            move |this, _, event: &NumberInputEvent, window, cx| {
                let NumberInputEvent::Step { action, .. } = event;
                if let Some(config) = this.current() {
                    let value = number.stepped(number.read(&config.cluster), *action);
                    this.set_number(number, value, cx);
                    this.show_number(at, window, cx);
                }
            },
        ));
        input
    });
    let inputs = inputs.collect();
    (inputs, subscriptions)
}

impl BuildConfiguratorWindow {
    fn set_number(&mut self, number: &Number, value: u32, cx: &mut Context<Self>) {
        if self
            .current()
            .is_some_and(|config| number.read(&config.cluster) != value)
        {
            self.edit(cx, |c| *(number.of)(&mut c.cluster) = value);
        }
    }

    fn show_number(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let policy = self
            .current()
            .unwrap_or_else(|| BuildConfiguration::new(""));
        let value = NUMBERS[at].read(&policy.cluster).to_string();
        self.cluster_numbers[at].update(cx, |input, cx| input.set_value_silent(value, window, cx));
    }

    /// Show the numbers of the configuration being edited.
    pub(super) fn sync_numbers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for at in 0..NUMBERS.len() {
            self.show_number(at, window, cx);
        }
    }

    pub(super) fn render_cluster(
        &mut self,
        config: &BuildConfiguration,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let policy = &config.cluster;
        let places = [
            (Place::Cluster, "Place.Cluster"),
            (Place::Mixed, "Place.Mixed"),
            (Place::ThisPc, "Place.ThisPc"),
        ]
        .map(|(place, key)| {
            choice_card(
                format!("bc-cluster-{key}"),
                policy.place == place,
                text(&format!("{key}.Label")),
                text(&format!("{key}.Summary")),
                p,
                cx.listener(move |this, _, _, cx| this.edit(cx, |c| c.cluster.place = place)),
            )
        });
        let mut content = v_flex()
            .gap_3()
            .children(notice(policy, cx))
            .child(h_flex().gap_3().items_stretch().children(places));
        if policy.place == Place::Mixed {
            content = content.child(steps(policy, cx));
        }
        if sends_any(policy) {
            content = content.child(self.render_limits(policy, p, cx));
        }
        section(text("Title"), text("Description"), p, content)
    }

    /// What happens to work on its way to the cluster.
    fn render_limits(
        &self,
        policy: &BuildPolicy,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let fallbacks = [
            (Fallback::RunHere, "Fallback.RunHere"),
            (Fallback::Fail, "Fallback.Fail"),
        ]
        .map(|(fallback, key)| {
            choice_card(
                format!("bc-cluster-{key}"),
                policy.fallback == fallback,
                text(&format!("{key}.Label")),
                text(&format!("{key}.Summary")),
                p,
                cx.listener(move |this, _, _, cx| this.edit(cx, |c| c.cluster.fallback = fallback)),
            )
        });
        let numbers = NUMBERS
            .iter()
            .zip(&self.cluster_numbers)
            .filter(|(number, _)| (number.shown)(policy))
            .map(|(number, input)| {
                labeled(
                    text(&format!("{}.Label", number.key)),
                    p,
                    v_flex()
                        .gap_1()
                        .child(NumberInput::new(input).small().w(px(160.)))
                        .child(hint(text(&format!("{}.Hint", number.key)), p)),
                )
            });
        let priorities = PRIORITIES.map(|(key, priority)| {
            Button::new(SharedString::from(format!("bc-cluster-priority-{key}")))
                .small()
                .label(text(&format!("Priority.{key}")))
                .selected(policy.priority == priority)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.edit(cx, |c| c.cluster.priority = priority)
                }))
        });
        let cache = Switch::new("bc-cluster-cache")
            .checked(policy.cache)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                let on = *on;
                this.edit(cx, |c| c.cluster.cache = on);
            }));
        let others = [
            labeled(
                text("Machines.Title"),
                p,
                v_flex()
                    .gap_1()
                    .child(TextInput::new(&self.machines))
                    .child(hint(text("Machines.Hint"), p)),
            )
            .into_any_element(),
            labeled(
                text("Priority.Title"),
                p,
                v_flex()
                    .gap_1()
                    .child(h_flex().gap_2().children(priorities))
                    .child(hint(text("Priority.Hint"), p)),
            )
            .into_any_element(),
            labeled(
                text("Cache.Title"),
                p,
                v_flex()
                    .gap_1()
                    .child(h_flex().child(cache))
                    .child(hint(text("Cache.Hint"), p)),
            )
            .into_any_element(),
        ];
        let notes = [
            policy.compiles_away().then(|| text("Note.Incremental")),
            Some(text("Note.OneMachine")),
        ];
        v_flex()
            .gap_3()
            .child(labeled(
                text("Fallback.Title"),
                p,
                h_flex().gap_3().items_stretch().children(fallbacks),
            ))
            .children(numbers)
            .children(others)
            .children(notes.into_iter().flatten().map(|note| hint(note, p)))
    }
}

fn hint(text: String, p: Palette) -> impl IntoElement {
    div().text_xs().text_color(p.muted).child(text)
}

/// The choices of [`Place::Mixed`], one row for each step.
fn steps(
    policy: &BuildPolicy,
    cx: &mut Context<BuildConfiguratorWindow>,
) -> impl IntoElement + use<> {
    let rows = STEPS.iter().map(|step| {
        // The program that sends a link is the one that sends the compiles.
        let stays = step.key == LINK && !policy.compiles_away();
        let chosen = if stays {
            StepPlace::ThisPc
        } else {
            *(step.of)(&mut policy.clone())
        };
        let buttons = [
            (StepPlace::Cluster, "Place.Cluster.Label"),
            (StepPlace::ThisPc, "Place.ThisPc.Label"),
        ]
        .map(|(place, label)| {
            let button = Button::new(SharedString::from(format!(
                "bc-cluster-{}-{place:?}",
                step.key
            )))
            .small()
            .label(text(label))
            .selected(chosen == place)
            .disabled(stays)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.edit(cx, |c| *(step.of)(&mut c.cluster) = place);
            }));
            if stays {
                button.tooltip(text("Step.LinkNeedsCompile"))
            } else {
                button
            }
        });
        h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .child(text(&format!("Step.{}", step.key))),
            )
            .children(buttons)
    });
    v_flex().gap_2().children(rows)
}

/// Why there is no cluster to send work to, if there is none.
fn notice(
    policy: &BuildPolicy,
    cx: &mut Context<BuildConfiguratorWindow>,
) -> Option<impl IntoElement + use<>> {
    if pulsar_nebula::cluster_available() {
        return None;
    }
    let fails = policy.fallback == Fallback::Fail && sends_any(policy);
    let (severity, key) = if pulsar_nebula::cluster_config().is_some() {
        (chrome::Severity::Warning, "Notice.NoSupport")
    } else if fails {
        (chrome::Severity::Warning, "Notice.NotSetUpFails")
    } else {
        (chrome::Severity::Info, "Notice.NotSetUp")
    };
    Some(
        chrome::message(severity, text(key), cx).child(
            Button::new("bc-cluster-settings")
                .icon(IconName::Settings)
                .label(text("OpenSettings"))
                .small()
                .outline()
                .on_click(|_, _, cx| {
                    cx.dispatch_action(&OpenEditorSettingsPage {
                        page: pulsar_settings::editor::nebula::PAGE.to_owned(),
                    });
                }),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_is_there() {
        let numbers = NUMBERS
            .iter()
            .flat_map(|n| [format!("{}.Label", n.key), format!("{}.Hint", n.key)]);
        let steps = STEPS.iter().map(|s| format!("Step.{}", s.key));
        let priorities = PRIORITIES.map(|(key, _)| format!("Priority.{key}"));
        for key in numbers.chain(steps).chain(priorities) {
            assert_ne!(text(&key), format!("Build.Cluster.{key}"));
        }
    }

    #[test]
    fn defaults_are_in_range_and_steps_stay_in_it() {
        for number in &NUMBERS {
            let value = number.read(&BuildPolicy::default());
            assert!((number.min..=number.max).contains(&value), "{}", number.key);
            assert_eq!(
                number.stepped(number.min, StepAction::Decrement),
                number.min
            );
            assert_eq!(
                number.stepped(number.max, StepAction::Increment),
                number.max
            );
        }
    }

    #[test]
    fn a_build_that_sends_nothing_shows_no_limits() {
        let mut policy = BuildPolicy {
            place: Place::ThisPc,
            ..BuildPolicy::default()
        };
        assert!(NUMBERS.iter().all(|n| !(n.shown)(&policy)));
        policy.place = Place::Mixed;
        policy.compile = StepPlace::ThisPc;
        let shown: Vec<_> = NUMBERS.iter().filter(|n| (n.shown)(&policy)).collect();
        assert_eq!(
            shown.len(),
            2,
            "the wait and the tries act on cooks and packs"
        );
    }
}
