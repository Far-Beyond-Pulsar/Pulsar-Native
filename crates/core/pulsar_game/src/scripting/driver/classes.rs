//! Class registry upkeep and module loading: resolving class references,
//! loading compiled modules, hot-reloading a class when its asset changes.
//! Entry point: [`ScriptDriver::reload_class_for_asset`].

use engine_backend::scene::SceneWorldExt;
use std::sync::Arc;

use pulsar_class::{ClassDefinition, ClassEntry, ClassId, ClassInstance, ClassRegistry};
use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::RuntimeError;

use super::reconcile::{depth, sort_roots};
use super::{DriverReport, ReloadRequests, ScannedClasses, ScriptDriver};
use crate::scripting::bind_class_slots;

impl ScriptDriver {
    pub(super) fn refresh_registry(&mut self) {
        if self.rescan_registry {
            // Read again from disk, so what was read ahead is stale too.
            self.definitions.clear();
            self.install_registry(ClassRegistry::scan(&self.project_root));
        }
    }

    fn install_registry(&mut self, registry: ClassRegistry) {
        self.registry = registry;
        self.templates.clear();
        if let Some(events) = &self.events {
            for entry in self.registry.entries() {
                events.bridge().add_class(&entry.name, entry.id.as_str());
            }
            self.predeclare_project_events();
        }
    }

    /// Bring the registry up to date for the class updates `events`, before
    /// they are applied: from what their announcing thread read, else from
    /// the disk now.
    pub(super) fn refresh_for_updates(&mut self, events: &[pulsar_events::AssetUpdated]) {
        // A class changed: what it declares and provides may have too.
        self.traits.clear();
        // What changed is not what was read ahead.
        for event in events {
            match event.id.as_deref() {
                Some(id) => {
                    self.definitions.remove(&ClassId::from(id));
                }
                None => self.definitions.clear(),
            }
        }
        let scanned = self
            .scanned
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        match scanned {
            Some(read) => {
                self.definitions.extend(read.definitions);
                self.install_registry(read.registry);
            }
            None => self.refresh_registry(),
        }
    }

    /// The definition of `entry`: as read ahead, else read now.
    pub(super) fn definition(&self, entry: &ClassEntry) -> Result<ClassDefinition, String> {
        match self.definitions.get(&entry.id) {
            Some(definition) => Ok(definition.clone()),
            None => entry.load_definition(),
        }
    }

    /// The class `instance` names: by GUID, then by its name hint.
    pub(super) fn resolve(&mut self, instance: &ClassInstance) -> Option<ClassEntry> {
        if let Some(entry) = self.registry.resolve(instance) {
            return Some(entry.clone());
        }
        self.refresh_registry();
        self.registry.resolve(instance).cloned()
    }

    /// The class a script names: its GUID, or else its name.
    pub(super) fn resolve_class_ref(&mut self, class_ref: &str) -> Option<ClassEntry> {
        let find = |registry: &ClassRegistry| {
            registry
                .by_id(&ClassId::from(class_ref))
                .or_else(|| registry.by_name(class_ref))
                .cloned()
        };
        if let Some(entry) = find(&self.registry) {
            return Some(entry);
        }
        self.refresh_registry();
        find(&self.registry)
    }

    /// The class a project setting names: by where it is (the class folder, or
    /// an asset in it), else by GUID or name (cooked content names it by id).
    pub(super) fn resolve_class_path(&mut self, class: &str) -> Option<ClassEntry> {
        if let Some(entry) = self.registry.by_asset(&self.project_root, class) {
            return Some(entry.clone());
        }
        self.refresh_registry();
        if let Some(entry) = self.registry.by_asset(&self.project_root, class) {
            return Some(entry.clone());
        }
        self.resolve_class_ref(class)
    }

    /// The runtime's name for `entry`'s script class, loading its module
    /// on first use. `None` when the class has no compiled script.
    pub(super) fn ensure_class_loaded(
        &mut self,
        entry: &ClassEntry,
        report: &mut DriverReport,
    ) -> Option<String> {
        if let Some(name) = self.loaded.get(&entry.id) {
            return Some(name.clone());
        }
        if self.runtime.has_class(&entry.name) {
            self.loaded.insert(entry.id.clone(), entry.name.clone());
            return Some(entry.name.clone());
        }
        let loaded = match self.modules.get(&self.project_root, entry) {
            Ok(None) => {
                tracing::info!(
                    class = %entry.name,
                    "Class has no compiled script module; nothing runs for it (compile the class)"
                );
                return None;
            }
            Ok(Some(module)) => self
                .runtime
                .load_class_bytes(&module.bytes, &module.path)
                .map(|(name, _)| name),
            Err((path, source)) => Err(RuntimeError::Io { path, source }),
        };
        match loaded {
            Ok(name) => {
                tracing::info!(class = %entry.name, "Loaded script class");
                self.loaded.insert(entry.id.clone(), name.clone());
                Some(name)
            }
            Err(error) => {
                let message = format!(
                    "script module of class '{}' did not load: {error}",
                    entry.name
                );
                tracing::warn!("{message}");
                report.failures.push(message);
                report.load_errors.push(error);
                None
            }
        }
    }

    /// Asset updates to apply at the start of the next frame. Share it with
    /// whatever receives asset events; see [`subscribe_class_reloads`](Self::subscribe_class_reloads).
    /// An update pushed here reloads from the module already held:
    /// [`subscribe_class_reloads`](Self::subscribe_class_reloads) reads the
    /// new one first.
    pub fn reload_requests(&self) -> ReloadRequests {
        Arc::clone(&self.reloads)
    }

    /// Queue every published Blueprint class update for the next frame's
    /// reload. The subscription never touches the driver or the world, so
    /// it is safe from any thread, even during the script phase.
    pub fn subscribe_class_reloads(&self) -> pulsar_events::AssetSubscription {
        let requests = self.reload_requests();
        let modules = self.modules.clone();
        let project_root = self.project_root.clone();
        let scanned = self.rescan_registry.then(|| Arc::clone(&self.scanned));
        pulsar_events::subscribe_asset_updates(
            Some(pulsar_events::AssetKind::Blueprint),
            move |event| {
                // A level's classes were read ahead: not this one any more.
                pulsar_class::note_class_changed();
                // Read here, on the announcing thread, not in the frame.
                let id = event.id.as_deref().map(ClassId::from);
                modules.refresh(&project_root, id.as_ref());
                if let Some(scanned) = &scanned {
                    read_classes(&project_root, id.as_ref(), scanned);
                }
                requests
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(event.clone());
            },
        )
    }

    /// Apply a class update now: reload the class's script module if the
    /// runtime has it (instances keep their state, see
    /// [`ScriptRuntime::reload_class`]), then bind the component slots of
    /// every live instance of the class again against its current
    /// components, and start the script of instances that had none (the
    /// class just got a compiled module). Returns the class name.
    pub fn reload_class_for_asset(
        &mut self,
        world: &World,
        event: &pulsar_events::AssetUpdated,
    ) -> Option<String> {
        let mut report = DriverReport::default();
        // A direct call: nothing has read the new module yet.
        let id = event.id.as_deref().map(ClassId::from);
        self.modules.forget(id.as_ref());
        if event.kind == pulsar_events::AssetKind::Blueprint {
            self.refresh_registry();
        }
        self.reload_class_for_asset_into(world, event, &mut report)
    }

    pub(super) fn reload_class_for_asset_into(
        &mut self,
        world: &World,
        event: &pulsar_events::AssetUpdated,
        report: &mut DriverReport,
    ) -> Option<String> {
        if event.kind != pulsar_events::AssetKind::Blueprint {
            return None;
        }
        // A class changed: what it declares and provides may have too.
        self.traits.clear();
        let by_id = event
            .id
            .as_deref()
            .and_then(|id| self.registry.by_id(&ClassId::from(id)))
            .cloned();
        let by_path = || {
            let name = event.path.as_ref()?.file_name()?.to_str()?;
            self.registry.by_name(name).cloned()
        };
        let entry = by_id.or_else(by_path)?;

        if let Some(class) = self.loaded.get(&entry.id).cloned() {
            if let Some(read) = self.modules.get(&self.project_root, &entry).transpose() {
                let loaded = read
                    .map_err(|(path, source)| RuntimeError::Io { path, source })
                    .and_then(|module| self.runtime.load_class_bytes(&module.bytes, &module.path));
                match loaded {
                    Ok((name, reloaded)) => {
                        report.dropped_calls.extend(
                            reloaded
                                .dropped
                                .into_iter()
                                .map(|call| (name.clone(), call)),
                        );
                        if name != class {
                            // The module was renamed: follow it.
                            tracing::warn!(class = %entry.name, module = %name, "Class module name changed on reload");
                            self.loaded.insert(entry.id.clone(), name.clone());
                        }
                        // Its subscriptions may have changed.
                        self.resubscribe(Some(&name), Some(world));
                    }
                    Err(error) => {
                        // The old code keeps running.
                        tracing::warn!(class = %entry.name, "Class updated but its script module did not reload: {error}");
                        report.load_errors.push(error);
                        return None;
                    }
                }
            }
        }

        let mut roots: Vec<(usize, String, Entity)> = self
            .tracked
            .iter()
            .filter(|(_, tracked)| tracked.class == entry.id)
            .map(|(entity, _)| {
                let stable = world.stable_id_of(*entity).unwrap_or_default().to_owned();
                (depth(world, *entity), stable, *entity)
            })
            .collect();
        sort_roots(&mut roots);
        for (_, _, root) in roots {
            match self.tracked.get(&root).and_then(|t| t.instance.clone()) {
                Some(id) => {
                    bind_class_slots(&mut self.runtime, &id, world, root);
                }
                None => {
                    if let Some(instance) = pulsar_class::world::class_instance_of(world, root) {
                        self.try_spawn(world, root, &instance.variable_overrides, &entry, report);
                    }
                }
            }
        }
        Some(entry.name)
    }
}

/// Read the classes again after an update of class `id`, for the next frame.
fn read_classes(
    project_root: &std::path::Path,
    id: Option<&ClassId>,
    scanned: &std::sync::Mutex<Option<ScannedClasses>>,
) {
    let registry = ClassRegistry::scan(project_root);
    let updated = id
        .and_then(|id| registry.by_id(id))
        .and_then(|entry| Some((entry.id.clone(), entry.load_definition().ok()?)));
    let mut scanned = scanned.lock().unwrap_or_else(|p| p.into_inner());
    // Several updates can arrive between two frames.
    let mut definitions = scanned
        .take()
        .map(|earlier| earlier.definitions)
        .unwrap_or_default();
    definitions.extend(updated);
    *scanned = Some(ScannedClasses {
        registry,
        definitions,
    });
}
