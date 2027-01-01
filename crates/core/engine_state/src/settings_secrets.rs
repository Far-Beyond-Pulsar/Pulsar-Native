//! Editor settings that are secrets (`pulsar_settings::editor::is_secret`).
//!
//! Their values are held in the [`ConfigManager`](crate::ConfigManager) like
//! any other setting, but `GlobalSettings` never writes them to a settings
//! file: it keeps them in the [`SecretStore`] the program installs, which in
//! the editor is the operating system's credential store.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;

/// Where secrets are kept. `account` names one setting (`owner/key`).
pub trait SecretStore: Send + Sync {
    fn load(&self, account: &str) -> anyhow::Result<Option<String>>;
    fn store(&self, account: &str, secret: &str) -> anyhow::Result<()>;
    fn delete(&self, account: &str) -> anyhow::Result<()>;
}

/// A [`SecretStore`], and what it is known to hold.
pub(crate) struct Secrets {
    store: Box<dyn SecretStore>,
    /// An account is here only after the store said what it holds, so a store
    /// that could not be read is never told to delete.
    known: Mutex<BTreeMap<String, String>>,
    /// Accounts already reported as unreadable.
    reported: Mutex<BTreeSet<String>>,
}

static INSTALLED: OnceLock<Arc<Secrets>> = OnceLock::new();

/// Keep the secret settings in `store` from now on. The first call counts.
pub fn set_secret_store(store: impl SecretStore + 'static) {
    let _ = INSTALLED.set(Arc::new(Secrets::new(store)));
}

pub(crate) fn installed() -> Option<Arc<Secrets>> {
    INSTALLED.get().cloned()
}

impl Secrets {
    pub(crate) fn new(store: impl SecretStore + 'static) -> Self {
        Self {
            store: Box::new(store),
            known: Mutex::default(),
            reported: Mutex::default(),
        }
    }

    /// The stored secret; `None` when there is none or the store cannot be
    /// read, which is logged once.
    pub(crate) fn load(&self, account: &str) -> Option<String> {
        match self.store.load(account) {
            Ok(Some(secret)) => {
                self.known.lock().insert(account.to_owned(), secret.clone());
                Some(secret)
            }
            Ok(None) => {
                self.known.lock().remove(account);
                None
            }
            Err(error) => {
                if self.reported.lock().insert(account.to_owned()) {
                    tracing::warn!("the secret `{account}` could not be read: {error:#}");
                }
                None
            }
        }
    }

    /// Make the store hold `secret`, or nothing when it is empty.
    pub(crate) fn keep(&self, account: &str, secret: &str) -> anyhow::Result<()> {
        let held = self.known.lock().get(account).cloned();
        if secret.is_empty() {
            if held.is_some() {
                self.store.delete(account)?;
                self.known.lock().remove(account);
            }
        } else if held.as_deref() != Some(secret) {
            self.store.store(account, secret)?;
            self.known
                .lock()
                .insert(account.to_owned(), secret.to_owned());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use engine_fs::virtual_fs;
    use parking_lot::Mutex;
    use pulsar_settings::editor::nebula;

    use super::{SecretStore, Secrets};
    use crate::{global_config, GlobalSettings};

    const ACCOUNT: &str = "nebula/submit_key";

    /// The settings are process-wide, so one test at a time.
    static SETTINGS: Mutex<()> = Mutex::new(());

    #[derive(Default)]
    struct Vault {
        held: Mutex<BTreeMap<String, String>>,
        broken: AtomicBool,
        deletes: Mutex<u32>,
    }

    impl Vault {
        fn held(&self) -> Option<String> {
            self.held.lock().get(ACCOUNT).cloned()
        }

        fn check(&self) -> anyhow::Result<()> {
            anyhow::ensure!(!self.broken.load(Ordering::Relaxed), "the vault is shut");
            Ok(())
        }
    }

    impl SecretStore for Arc<Vault> {
        fn load(&self, account: &str) -> anyhow::Result<Option<String>> {
            self.check()?;
            Ok(self.held.lock().get(account).cloned())
        }

        fn store(&self, account: &str, secret: &str) -> anyhow::Result<()> {
            self.check()?;
            self.held.lock().insert(account.into(), secret.into());
            Ok(())
        }

        fn delete(&self, account: &str) -> anyhow::Result<()> {
            self.check()?;
            *self.deletes.lock() += 1;
            self.held.lock().remove(account);
            Ok(())
        }
    }

    /// An editor started on the settings folder `dir`.
    fn editor(dir: &Path, vault: Option<&Arc<Vault>>) -> GlobalSettings {
        nebula::register(global_config());
        set_key("");
        GlobalSettings::with_dir(dir)
            .with_secrets(vault.map(|vault| Arc::new(Secrets::new(vault.clone()))))
    }

    fn set_key(key: &str) {
        GlobalSettings::with_dir(std::env::temp_dir())
            .set(nebula::OWNER, nebula::SUBMIT_KEY, key)
            .unwrap();
    }

    fn key() -> String {
        let value = global_config()
            .get(nebula::NS, nebula::OWNER, nebula::SUBMIT_KEY)
            .unwrap();
        value.as_str().unwrap().to_owned()
    }

    fn file(dir: &Path) -> String {
        virtual_fs::read_to_string(&dir.join("editor/nebula.toml")).unwrap_or_default()
    }

    fn write_plain(dir: &Path) {
        virtual_fs::create_dir_all(&dir.join("editor")).unwrap();
        virtual_fs::write_file(
            &dir.join("editor/nebula.toml"),
            b"coordinators = \"a:7440\"\nsubmit_key = \"plain-secret\"\n",
        )
        .unwrap();
    }

    fn save(settings: &GlobalSettings) -> anyhow::Result<()> {
        settings.save_owner_keys(nebula::OWNER, &[nebula::COORDINATORS, nebula::SUBMIT_KEY])
    }

    #[test]
    fn a_plain_text_key_moves_to_the_store_and_leaves_the_file() {
        let _one = SETTINGS.lock();
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(Vault::default());
        write_plain(dir.path());

        editor(dir.path(), Some(&vault)).load_all();

        assert_eq!(vault.held().as_deref(), Some("plain-secret"));
        assert_eq!(key(), "plain-secret");
        let file = file(dir.path());
        assert!(!file.contains("plain-secret") && !file.contains("submit_key"));
        assert!(file.contains("a:7440"), "the other settings stay: {file}");
    }

    #[test]
    fn a_key_is_saved_to_the_store_read_back_and_removed() {
        let _one = SETTINGS.lock();
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(Vault::default());

        let settings = editor(dir.path(), Some(&vault));
        set_key("typed-secret");
        save(&settings).unwrap();
        assert_eq!(vault.held().as_deref(), Some("typed-secret"));
        assert!(!file(dir.path()).contains("typed-secret"));

        let next = editor(dir.path(), Some(&vault));
        next.load_all();
        assert_eq!(key(), "typed-secret");

        set_key("");
        save(&next).unwrap();
        assert_eq!(vault.held(), None);
    }

    #[test]
    fn a_store_that_cannot_be_used_loses_nothing() {
        let _one = SETTINGS.lock();
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(Vault::default());
        vault.broken.store(true, Ordering::Relaxed);
        write_plain(dir.path());

        let settings = editor(dir.path(), Some(&vault));
        settings.load_all();
        assert_eq!(key(), "plain-secret", "the key still works");
        let error = save(&settings).unwrap_err();
        assert!(!format!("{error:#}").contains("plain-secret"));
        assert!(
            file(dir.path()).contains("plain-secret"),
            "it stays until it can move"
        );

        // A store that could not be read is not emptied by a later save.
        vault.held.lock().insert(ACCOUNT.into(), "kept".into());
        virtual_fs::write_file(&dir.path().join("editor/nebula.toml"), b"").unwrap();
        let settings = editor(dir.path(), Some(&vault));
        settings.load_all();
        vault.broken.store(false, Ordering::Relaxed);
        save(&settings).unwrap();
        assert_eq!(vault.held().as_deref(), Some("kept"));
        assert_eq!(*vault.deletes.lock(), 0);
    }

    #[test]
    fn without_a_store_a_key_is_neither_written_nor_removed() {
        let _one = SETTINGS.lock();
        let dir = tempfile::tempdir().unwrap();

        let settings = editor(dir.path(), None);
        set_key("only-in-memory");
        save(&settings).unwrap();
        assert!(!file(dir.path()).contains("only-in-memory"));

        write_plain(dir.path());
        save(&settings).unwrap();
        assert!(file(dir.path()).contains("plain-secret"));
    }

    #[test]
    fn a_damaged_file_is_not_quoted_in_the_error() {
        let _one = SETTINGS.lock();
        let dir = tempfile::tempdir().unwrap();
        virtual_fs::create_dir_all(&dir.path().join("editor")).unwrap();
        virtual_fs::write_file(
            &dir.path().join("editor/nebula.toml"),
            b"submit_key = \"plain-secret\n",
        )
        .unwrap();

        let error = editor(dir.path(), None)
            .validate_owner_file(nebula::OWNER)
            .unwrap_err();

        assert!(!format!("{error:#} {error:?}").contains("plain-secret"));
    }
}
