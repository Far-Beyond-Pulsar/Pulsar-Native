//! A pack whose compression runs in many jobs, on this machine.

mod support;

use std::sync::{Arc, Mutex};

use pulsar_content::PackSettings;
use pulsar_nebula::Observer;
use pulsar_nebula::proto::{BuildId, Event, EventKind, Graph, Outcome};

use support::{content, same_set, small};

/// The title, outcome and log of every job that ends.
#[derive(Default)]
struct Seen(Mutex<Vec<(String, Outcome)>>, Mutex<Vec<String>>);

impl Observer for Seen {
    fn event(&self, _: BuildId, graph: &Graph, event: &Event) {
        let title = &graph.jobs()[event.job.0 as usize].title;
        match &event.kind {
            EventKind::Finished(outcome) => {
                self.0
                    .lock()
                    .unwrap()
                    .push((title.clone(), outcome.clone()));
            }
            EventKind::Log(line) => self.1.lock().unwrap().push(format!("{title}: {line}")),
            _ => {}
        }
    }
}

#[test]
fn the_shards_write_the_set_that_one_job_writes() {
    let seen = Arc::new(Seen::default());
    pulsar_nebula::local().observe(seen.clone());
    let files = content(1);
    for settings in [PackSettings::DEV, PackSettings::SHIPPING] {
        same_set(&files, small(settings), 128 * 1024);
        // As the engine sets it, and in one shard.
        same_set(&files, settings, 32 * 1024 * 1024);
    }
    same_set(&Default::default(), PackSettings::DEV, 1024);

    let ended = seen.0.lock().unwrap();
    assert!(ended.iter().all(|(_, o)| *o == Outcome::Succeeded));
    let shards = ended
        .iter()
        .filter(|(title, _)| title.starts_with("Pack: compress "))
        .count();
    assert!(shards > 10, "{shards} shards");
    let log = seen.1.lock().unwrap();
    assert!(
        log.iter()
            .any(|l| l.starts_with("Pack: compress 1/") && l.contains("level 15"))
    );
    assert!(
        log.iter()
            .any(|l| l.starts_with("Pack: assemble: ") && l.contains("containers"))
    );
}
