//! Textures that could not be read. Such an image is drawn as its stand-in (a
//! white surface), so the Problems panel names it, why, and who samples it.
//!
//! The texture loader reports here: an entry per file, removed when the file
//! loads after all. A load is the only work; a successful one reads one atomic
//! while nothing has failed. The log gets a line when a file first fails or
//! fails for another reason.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use pulsar_findings::{Action, Category, Finding, FindingSource, Location, Severity};

/// Files listed by name; more are only counted.
const LISTED: usize = 32;
/// Users remembered for a file.
const USERS: usize = 8;

#[derive(Default)]
struct Ledger {
    /// Why each file that could not be read could not.
    failed: BTreeMap<String, String>,
    /// What samples each file, whether it loads or not.
    users: HashMap<String, BTreeSet<String>>,
}

static FAILED: AtomicUsize = AtomicUsize::new(0);

/// Announced when what [`findings`] lists changes.
static CHANGED: pulsar_plugins::Listeners = pulsar_plugins::Listeners::new();

fn ledger() -> MutexGuard<'static, Ledger> {
    // Static: written by loader threads, which have no engine context, and read
    // by the findings worker.
    static LEDGER: std::sync::OnceLock<Mutex<Ledger>> = std::sync::OnceLock::new();
    LEDGER
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `user` (a material's source, say) samples the texture at `source` (a
/// [`crate::texture_assets::texture_source`]).
pub fn note_user(source: &str, user: &str) {
    let mut ledger = ledger();
    let users = ledger.users.entry(source.to_owned()).or_default();
    if users.len() < USERS && users.insert(user.to_owned()) && ledger.failed.contains_key(source) {
        drop(ledger);
        CHANGED.announce();
    }
}

#[cfg_attr(not(feature = "gpu"), allow(dead_code))]
pub(crate) fn note_load<T>(source: &str, result: &Result<T, String>) {
    match result {
        Ok(_) if FAILED.load(Ordering::Acquire) == 0 => {}
        Ok(_) => {
            let mut ledger = ledger();
            let removed = ledger.failed.remove(source).is_some();
            FAILED.store(ledger.failed.len(), Ordering::Release);
            drop(ledger);
            if removed {
                CHANGED.announce();
            }
        }
        Err(reason) => {
            let mut ledger = ledger();
            if ledger.failed.get(source) != Some(reason) {
                tracing::warn!("texture '{source}' could not be read: {reason}");
                ledger.failed.insert(source.to_owned(), reason.clone());
                FAILED.store(ledger.failed.len(), Ordering::Release);
                drop(ledger);
                CHANGED.announce();
            }
        }
    }
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map_or_else(
        || path.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn findings() -> Vec<Finding> {
    if FAILED.load(Ordering::Acquire) == 0 {
        return Vec::new();
    }
    let ledger = ledger();
    let mut findings: Vec<Finding> = ledger
        .failed
        .iter()
        .take(LISTED)
        .map(|(source, reason)| {
            let name = file_name(source);
            let users = ledger.users.get(source).map_or_else(String::new, |users| {
                let users: Vec<&str> = users.iter().map(String::as_str).collect();
                format!(" Used by: {}.", users.join(", "))
            });
            Finding::new(
                format!("texture-unreadable:{source}"),
                Category::Project,
                Severity::Error,
                format!("Texture {name} cannot be read: it is drawn as a plain stand-in"),
            )
            .detail(format!("{reason}. File: {source}.{users}"))
            .subject(name)
            .location(Location::Asset(PathBuf::from(source)))
            .action(
                "Open image",
                Action::OpenFile {
                    path: PathBuf::from(source),
                    line: 0,
                    column: 0,
                },
            )
        })
        .collect();
    let more = ledger.failed.len().saturating_sub(LISTED);
    if more > 0 {
        findings.push(
            Finding::new(
                "texture-unreadable-more",
                Category::Project,
                Severity::Error,
                format!("{more} more textures cannot be read"),
            )
            .detail("The log names each of them.")
            .subject("Textures"),
        );
    }
    findings
}

inventory::submit! {
    FindingSource {
        origin: pulsar_plugins::engine_origin!(),
        id: "texture_failures",
        label: "Unreadable textures",
        collect: findings,
        changes: &CHANGED,
        recheck: || None,
    }
}

#[cfg(all(test, feature = "gpu"))]
mod tests {
    use super::*;
    use crate::texture_assets::load_texture_tier;

    fn finding(source: &str) -> Option<Finding> {
        findings()
            .into_iter()
            .find(|f| f.key == format!("texture-unreadable:{source}"))
    }

    #[test]
    fn a_failed_load_and_its_recovery_are_announced() {
        use std::sync::Arc;
        let told = Arc::new(AtomicUsize::new(0));
        let counted = told.clone();
        let _subscription = CHANGED.subscribe(move || {
            counted.fetch_add(1, Ordering::Relaxed);
        });
        // Other tests announce too, so at least one more each time.
        let mut expect_more = {
            let told = told.clone();
            let mut last = 0;
            move |what: &str| {
                let now = told.load(Ordering::Relaxed);
                assert!(now > last, "{what}");
                last = now;
            }
        };
        note_load::<()>("announce-me", &Err("broken".into()));
        expect_more("a failure");
        note_user("announce-me", "assets/rock");
        expect_more("a new user of it");
        note_load("announce-me", &Ok(()));
        expect_more("it loads again");
    }

    #[test]
    fn an_unreadable_texture_is_listed_until_it_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.png");
        std::fs::write(&path, b"not a picture").unwrap();
        let source = crate::texture_assets::texture_source_for_file(&path);
        note_user(&source, "assets/rock");

        assert!(load_texture_tier(&source, 0).is_err());
        assert!(load_texture_tier(&source, 0).is_err());
        let listed = finding(&source).expect("listed");
        assert!(listed.title.contains("broken.png"), "{}", listed.title);
        let detail = listed.detail;
        assert!(detail.contains("could not decode"), "{detail}");
        assert!(detail.contains("Used by: assets/rock."), "{detail}");

        image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 255]))
            .save(&path)
            .unwrap();
        assert!(load_texture_tier(&source, 0).is_ok());
        assert!(finding(&source).is_none());
    }
}
