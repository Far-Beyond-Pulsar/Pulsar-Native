//! Installing what a requirement offers ([`pulsar_platforms::Install`]).
//!
//! Only the button starts one: no check and no build does. It runs as an
//! editor task with its progress, and the platform is checked again when it
//! ends.

use std::collections::HashMap;

use engine_state::build_config::TargetPlatform;
use gpui::Context;
use pulsar_platforms::{Install, Requirement};
use rust_i18n::t;

use super::BuildConfiguratorWindow;

/// A view that shows requirements and runs what they offer to install.
pub(crate) trait InstallHost: Sized + 'static {
    fn installs(&mut self) -> &mut Installs;
    /// What was checked of each platform; an install forgets its platform's.
    fn finished(&mut self, key: Key, result: Result<(), String>);
}

impl InstallHost for BuildConfiguratorWindow {
    fn installs(&mut self) -> &mut Installs {
        &mut self.installs
    }

    fn finished(&mut self, key: Key, result: Result<(), String>) {
        self.installs.finished(key, result, &mut self.requirements);
    }
}

/// Which requirement of which platform.
pub(crate) type Key = (TargetPlatform, String);

/// Where an install asked for stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum State {
    /// Running, this far through its download.
    Running(u8),
    /// It failed: what to show.
    Failed(String),
}

/// The installs the window has started.
#[derive(Default)]
pub(crate) struct Installs(HashMap<Key, State>);

/// What the task tells the window.
enum Said {
    Percent(u8),
    Done(Result<(), String>),
}

fn percent(received: u64, size: u64) -> u8 {
    (received.saturating_mul(100) / size.max(1)).min(100) as u8
}

impl Installs {
    pub(crate) fn state(&self, key: &Key) -> Option<&State> {
        self.0.get(key)
    }

    /// Note that `key`'s install starts; `false` while it is already running.
    fn start(&mut self, key: Key) -> bool {
        if matches!(self.0.get(&key), Some(State::Running(_))) {
            return false;
        }
        self.0.insert(key, State::Running(0));
        true
    }

    /// `key`'s install ended. What was checked of its platform is forgotten,
    /// so that it is checked again.
    pub(crate) fn finished(
        &mut self,
        key: Key,
        result: Result<(), String>,
        checked: &mut HashMap<TargetPlatform, Option<Vec<Requirement>>>,
    ) {
        checked.remove(&key.0);
        match result {
            Ok(()) => self.0.remove(&key),
            Err(error) => self.0.insert(key, State::Failed(error)),
        };
    }
}

/// Run `offer` as an editor task: the user clicked its button.
pub(crate) fn install<H: InstallHost>(host: &mut H, key: Key, offer: Install, cx: &mut Context<H>) {
    if !host.installs().start(key.clone()) {
        return;
    }
    cx.notify();
    let description = editor_task_queue::TaskDescription::new(
        t!("Build.Requirements.InstallTask", name = &offer.name).to_string(),
        "Build",
        editor_task_queue::TaskDuration::Long,
    );
    let (said, heard) = smol::channel::unbounded();
    editor_task_queue::global().submit(description, move |task| {
        task.set_phase(t!("Build.Requirements.Downloading", source = &offer.source));
        let mut shown = 0;
        let result = offer.run(&mut |received| {
            let now = percent(received, offer.size);
            if now > shown {
                shown = now;
                task.report_progress(f32::from(now) / 100.0, "");
                let _ = said.send_blocking(Said::Percent(now));
            }
        });
        let _ = said.send_blocking(Said::Done(result.clone()));
        result
    });
    cx.spawn(async move |this, cx| {
        loop {
            // A closed channel without a result is a task that died.
            let said = heard.recv().await.unwrap_or_else(|_| {
                Said::Done(Err(t!("Build.Requirements.InstallStopped").to_string()))
            });
            let done = matches!(said, Said::Done(_));
            let updated = this.update(cx, |this, cx| {
                match said {
                    Said::Percent(now) => {
                        this.installs().0.insert(key.clone(), State::Running(now));
                    }
                    Said::Done(result) => this.finished(key.clone(), result),
                }
                cx.notify();
            });
            if done || updated.is_err() {
                break;
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finished_install_has_its_platform_checked_again() {
        let key: Key = (TargetPlatform::MetaQuest, "Loader".into());
        let mut installs = Installs::default();
        let mut checked = HashMap::from([
            (TargetPlatform::MetaQuest, Some(Vec::new())),
            (TargetPlatform::AndroidAarch64, Some(Vec::new())),
        ]);

        assert!(installs.start(key.clone()));
        assert!(!installs.start(key.clone()), "one at a time");
        installs.finished(key.clone(), Err("no network".into()), &mut checked);
        assert_eq!(
            installs.state(&key),
            Some(&State::Failed("no network".into()))
        );
        assert!(!checked.contains_key(&TargetPlatform::MetaQuest));
        assert!(checked.contains_key(&TargetPlatform::AndroidAarch64));

        assert!(
            installs.start(key.clone()),
            "a failed one can be tried again"
        );
        installs.finished(key.clone(), Ok(()), &mut checked);
        assert_eq!(installs.state(&key), None);
    }

    #[test]
    fn progress_is_a_percentage_of_the_stated_size() {
        assert_eq!(percent(0, 200), 0);
        assert_eq!(percent(50, 200), 25);
        assert_eq!(percent(500, 200), 100);
        assert_eq!(percent(1, 0), 100);
    }
}
