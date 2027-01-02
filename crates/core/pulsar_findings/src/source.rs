//! Findings a plugin contributes: a check the editor's collector runs while
//! the plugin is enabled, each time the plugin announces a change.
//!
//! ```ignore
//! p.add(pulsar_findings::FindingSource {
//!     origin: p.origin(),
//!     id: "budgets",
//!     label: "Virtual geometry",
//!     collect: my_budget_findings,
//!     changes: &BUDGETS_CHANGED,
//!     recheck: || None,
//! });
//! ```
//!
//! `collect` runs on a worker thread when [`FindingSource::changes`] is
//! announced, and also after a change to a setting, the open project, its
//! files or the plugin set. Nothing runs it on a timer, so announce every
//! change to what it reads. Read state the
//! plugin already keeps (atomics, the last frame's stats), never wait on the
//! GPU or a lock the frame holds, and return the complete set (empty when all
//! is well).

use std::collections::BTreeSet;
use std::time::Duration;

use pulsar_plugins::{Listeners, Subscription};

use crate::{Finding, FindingAction, Message, publish};

/// A plugin's check.
pub struct FindingSource {
    /// The plugin's root crate (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Stable within the plugin (`"budgets"`).
    pub id: &'static str,
    /// The source's name in the panel (where its findings without a
    /// subject are grouped).
    pub label: &'static str,
    pub collect: fn() -> Vec<Finding>,
    /// Announced after every change to what `collect` reads.
    pub changes: &'static Listeners,
    /// Asked after each `collect`: how long until it must run again for what
    /// nothing can announce (something that ends outside this process, or
    /// without telling anyone). `None` when `changes` tells everything.
    pub recheck: fn() -> Option<Duration>,
}

impl pulsar_plugins::Contribution for FindingSource {
    const CATEGORY: &'static str = "findings.source";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }

    fn label(&self) -> String {
        self.label.to_string()
    }
}

pulsar_plugins::registration!(FindingSource);

/// A plugin's translations of the [`Message`]s its findings carry, registered
/// by its editor side. A game registers none and keeps the English.
///
/// ```ignore
/// p.add(pulsar_findings::FindingTranslator {
///     origin: p.origin(),
///     id: "physics",
///     prefix: "Physics.Problem.",
///     template: |key| rust_i18n::t!(key).into_owned(),
/// });
/// ```
pub struct FindingTranslator {
    /// The plugin's root crate (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Stable within the plugin.
    pub id: &'static str,
    /// The start of the keys it translates.
    pub prefix: &'static str,
    /// The text of a key in the current language.
    pub template: fn(&str) -> String,
}

impl pulsar_plugins::Contribution for FindingTranslator {
    const CATEGORY: &'static str = "findings.translator";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }

    fn label(&self) -> String {
        self.prefix.to_string()
    }
}

pulsar_plugins::registration!(FindingTranslator);

/// `message` in the current language, `english` when nothing translates it.
fn shown(message: Option<&Message>, english: &str) -> String {
    message
        .and_then(|message| {
            let translator = pulsar_plugins::registered::<FindingTranslator>()
                .find(|translator| message.key.starts_with(translator.prefix))?;
            Some(message.shown(&translator.template))
        })
        .unwrap_or_else(|| english.to_owned())
}

impl Finding {
    /// The title to show, in the editor's language.
    pub fn shown_title(&self) -> String {
        shown(self.title_message.as_ref(), &self.title)
    }

    /// The detail to show, in the editor's language.
    pub fn shown_detail(&self) -> String {
        shown(self.detail_message.as_ref(), &self.detail)
    }
}

impl FindingAction {
    /// The button's text, in the editor's language.
    pub fn shown_label(&self) -> String {
        shown(self.label_message.as_ref(), &self.label)
    }
}

/// The store name of a registered source.
fn source_name(source: &FindingSource) -> String {
    format!("{}#{}", source.label, source.id)
}

/// Call `listener` on every announced change of an enabled plugin's check,
/// until the subscriptions drop. Subscribe again after the plugin set
/// changes.
#[must_use = "the listeners are removed when the subscriptions drop"]
pub fn subscribe_registered(listener: impl Fn() + Clone + Send + 'static) -> Vec<Subscription> {
    pulsar_plugins::registered::<FindingSource>()
        .map(|source| source.changes.subscribe(listener.clone()))
        .collect()
}

/// The soonest that an enabled plugin's check asks to run again
/// ([`FindingSource::recheck`]).
pub fn registered_recheck() -> Option<Duration> {
    pulsar_plugins::registered::<FindingSource>()
        .filter_map(|source| (source.recheck)())
        .min()
}

/// Run every enabled plugin's check and publish each result; withdraw the
/// sources published by the previous call that are gone now (their plugin was
/// disabled). `previous` is what the last call returned.
pub fn collect_registered(previous: &BTreeSet<String>) -> BTreeSet<String> {
    let mut now = BTreeSet::new();
    for source in pulsar_plugins::registered::<FindingSource>() {
        let name = source_name(source);
        publish(&name, (source.collect)());
        now.insert(name);
    }
    for gone in previous.difference(&now) {
        publish(gone, Vec::new());
    }
    now
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CHANGES: Listeners = Listeners::new();

    pulsar_plugins::inventory::submit! {
        FindingSource {
            origin: pulsar_plugins::engine_origin!(),
            id: "announcing",
            label: "Test",
            collect: Vec::new,
            changes: &CHANGES,
            recheck: || Some(Duration::from_secs(7)),
        }
    }

    #[test]
    fn a_registered_check_wakes_its_subscriber_and_says_when_to_ask_again() {
        static TOLD: AtomicUsize = AtomicUsize::new(0);
        let subscriptions = subscribe_registered(|| {
            TOLD.fetch_add(1, Ordering::Relaxed);
        });
        CHANGES.announce();
        assert_eq!(TOLD.load(Ordering::Relaxed), 1);
        drop(subscriptions);
        CHANGES.announce();
        assert_eq!(TOLD.load(Ordering::Relaxed), 1);
        assert_eq!(registered_recheck(), Some(Duration::from_secs(7)));
    }
}
