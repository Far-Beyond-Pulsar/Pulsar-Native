//! The compiled modules a session holds, so that loading a class reads no file
//! on the thread that drives the game (the editor's UI thread during Play).
//!
//! A Play session reads them before it starts ([`ClassModules::read`], off the
//! UI thread) and they are read again on the thread that announces a class
//! update ([`ClassModules::refresh`]). What was not read ahead is read when
//! first asked for.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use pulsar_class::{ClassEntry, ClassId, ClassRegistry};

use super::config::{module_file, read_module_bytes};

/// A compiled module file as last read.
#[derive(Clone)]
pub(super) struct StoredModule {
    pub(super) path: PathBuf,
    pub(super) bytes: Arc<[u8]>,
}

/// `None`: the class had no compiled module when it was read ahead.
type Held = HashMap<ClassId, (ClassEntry, Option<StoredModule>)>;

/// Shared by the driver and its asset-update subscription.
#[derive(Clone, Default)]
pub(crate) struct ClassModules(Arc<Mutex<Held>>);

impl ClassModules {
    /// The modules of every class of `registry`. Reads the disk.
    pub(crate) fn read(project_root: &Path, registry: &ClassRegistry) -> Self {
        let held = registry
            .entries()
            .iter()
            .filter_map(|entry| {
                let module = read_stored(project_root, entry).ok()?;
                Some((entry.id.clone(), (entry.clone(), module)))
            })
            .collect();
        Self(Arc::new(Mutex::new(held)))
    }

    /// The module of `entry`: as held, else read now (and kept). `Ok(None)`:
    /// the class has no compiled module.
    pub(super) fn get(
        &self,
        project_root: &Path,
        entry: &ClassEntry,
    ) -> Result<Option<StoredModule>, (PathBuf, std::io::Error)> {
        if let Some((_, module)) = self.held().get(&entry.id) {
            return Ok(module.clone());
        }
        let module = read_stored(project_root, entry)?;
        // A missing one is not kept here: nothing may announce its arrival.
        if module.is_some() {
            self.held()
                .insert(entry.id.clone(), (entry.clone(), module.clone()));
        }
        Ok(module)
    }

    /// Forget what is held of class `id`, or of every class: the next
    /// [`get`](Self::get) reads it.
    pub(super) fn forget(&self, id: Option<&ClassId>) {
        match id {
            Some(id) => {
                self.held().remove(id);
            }
            None => self.held().clear(),
        }
    }

    /// Class `id` changed: read its module again here, on the caller's thread.
    /// An update that names no id drops everything.
    pub(super) fn refresh(&self, project_root: &Path, id: Option<&ClassId>) {
        let Some(id) = id else {
            self.forget(None);
            return;
        };
        // A class nothing was read of is read when it is first asked for.
        let Some((entry, _)) = self.held().remove(id) else {
            return;
        };
        if let Ok(module) = read_stored(project_root, &entry) {
            self.held().insert(id.clone(), (entry, module));
        }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }
}

fn read_stored(
    project_root: &Path,
    entry: &ClassEntry,
) -> Result<Option<StoredModule>, (PathBuf, std::io::Error)> {
    let path = module_file(project_root, entry);
    match read_module_bytes(&path) {
        None => Ok(None),
        Some(Ok(bytes)) => Ok(Some(StoredModule {
            path,
            bytes: bytes.into(),
        })),
        Some(Err(error)) => Err((path, error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripting::driver::{DriverReport, ScriptDriver, ScriptingConfig};
    use pulsar_class::ModuleStore;
    use pulsar_script_vm::Module;

    fn class(root: &Path, id: &str) -> ClassEntry {
        ClassEntry {
            id: ClassId::from(id),
            name: "Door".into(),
            dir: root.join("Door.class"),
        }
    }

    fn compile(root: &Path, entry: &ClassEntry, version: u32) {
        let mut module = Module::new("Door");
        module.class_version = version;
        ModuleStore::of_project(root)
            .write(
                entry,
                "blueprint",
                String::new(),
                module.to_json().unwrap().as_bytes(),
            )
            .unwrap();
    }

    fn version(modules: &ClassModules, root: &Path, entry: &ClassEntry) -> Option<u32> {
        let stored = modules.get(root, entry).unwrap()?;
        Some(Module::decode(&stored.bytes).unwrap().class_version)
    }

    #[test]
    fn a_driver_loads_a_class_from_what_was_read_ahead() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let entry = class(root, "read-ahead-driver");
        compile(root, &entry, 1);
        let registry = ClassRegistry::from_entries(vec![entry.clone()]);
        let mut driver = ScriptDriver::with_read_parts(
            crate::scripting::new_runtime(),
            root,
            registry.clone(),
            ScriptingConfig::default(),
            Arc::new(pulsar_traits::TraitIndex::live(root)),
            ClassModules::read(root, &registry),
            Default::default(),
        );
        // Nothing left to read: loading the class can only use what is held.
        ModuleStore::of_project(root).remove(&entry.id);

        let mut report = DriverReport::default();
        assert_eq!(
            driver.ensure_class_loaded(&entry, &mut report).as_deref(),
            Some("Door")
        );
    }

    #[test]
    fn a_module_read_ahead_is_not_read_again_until_its_class_is_updated() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let entry = class(root, "read-ahead-door");
        compile(root, &entry, 1);
        let registry = ClassRegistry::from_entries(vec![entry.clone()]);
        let modules = ClassModules::read(root, &registry);

        compile(root, &entry, 2);
        assert_eq!(version(&modules, root, &entry), Some(1), "no file was read");

        modules.refresh(root, Some(&entry.id));
        assert_eq!(version(&modules, root, &entry), Some(2));
        compile(root, &entry, 3);
        assert_eq!(
            version(&modules, root, &entry),
            Some(2),
            "read by the refresh"
        );

        modules.refresh(root, None);
        assert_eq!(version(&modules, root, &entry), Some(3));
    }

    #[test]
    fn a_class_without_a_module_is_known_to_have_none() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let entry = class(root, "read-ahead-nothing");
        let registry = ClassRegistry::from_entries(vec![entry.clone()]);
        let modules = ClassModules::read(root, &registry);

        compile(root, &entry, 1);
        assert_eq!(version(&modules, root, &entry), None, "no file was read");
        modules.refresh(root, Some(&entry.id));
        assert_eq!(
            version(&modules, root, &entry),
            Some(1),
            "compiled during Play"
        );
    }
}
