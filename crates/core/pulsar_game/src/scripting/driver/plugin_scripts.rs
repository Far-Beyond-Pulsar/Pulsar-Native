//! Scripts plugins run themselves: the driver's side of
//! [`ScriptHost`], and the point in a frame where they do.

use std::collections::HashMap;
use std::path::Path;

use engine_backend::scene::game_hooks::{script_phases, ScriptHost};
use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::{RuntimeError, ScriptRuntime};
use pulsar_script_vm::Value;

use super::{DriverReport, ScriptDriver};

/// The instances plugins started, and whether an error stopped one.
#[derive(Default)]
pub(super) struct PluginScripts {
    failed: HashMap<String, bool>,
}

impl PluginScripts {
    pub(super) fn note_failures(&mut self, errors: &[RuntimeError]) {
        for error in errors {
            if let RuntimeError::Script { object_id, .. } = error {
                if let Some(failed) = self.failed.get_mut(object_id) {
                    *failed = true;
                }
            }
        }
    }
}

struct Host<'a> {
    runtime: &'a mut ScriptRuntime,
    scripts: &'a mut PluginScripts,
    errors: &'a mut Vec<RuntimeError>,
}

impl ScriptHost for Host<'_> {
    fn load(&mut self, module: &[u8], path: &Path) -> Result<(), String> {
        self.runtime
            .load_class_bytes(module, path)
            .map(drop)
            .map_err(|error| error.to_string())
    }

    fn start(
        &mut self,
        world: &mut World,
        id: &str,
        class: &str,
        object: Entity,
        variables: &[(String, Value)],
    ) -> Result<(), String> {
        self.runtime
            .spawn(id, class, Some(object), variables)
            .map_err(|error| error.to_string())?;
        if let Err(error) = self.runtime.begin_play_now(id, world) {
            let message = error.to_string();
            self.errors.push(error);
            let _ = self.runtime.despawn(id, world);
            return Err(message);
        }
        self.scripts.failed.insert(id.to_owned(), false);
        Ok(())
    }

    fn call(&mut self, world: &mut World, id: &str, function: &str) {
        match self.runtime.send_event(id, function, &[], world) {
            Ok(_) | Err(RuntimeError::UnknownEvent { .. }) => {}
            Err(error) => self.errors.push(error),
        }
    }

    fn read(&self, id: &str, variable: &str) -> Option<Value> {
        self.runtime.variable(id, variable).cloned()
    }

    fn has_failed(&self, id: &str) -> bool {
        self.scripts.failed.get(id).copied().unwrap_or(true)
    }

    fn end(&mut self, world: &mut World, id: &str) {
        self.scripts.failed.remove(id);
        if let Err(error) = self.runtime.despawn(id, world) {
            self.errors.push(error);
        }
    }
}

impl ScriptDriver {
    /// What plugins find out for their scripts by reading alone
    /// (`ScriptPhaseRegistration::look`).
    pub(super) fn look_for_scripts(&self, world: &World) {
        if !self.authority {
            return;
        }
        profiling::profile_scope!("Script::look");
        for look in script_phases().into_iter().filter_map(|phase| phase.look) {
            look(world, self.frame_delta as f32);
        }
    }

    /// Let plugins run their scripts (`ScriptPhaseRegistration`), where this
    /// game decides.
    pub(super) fn run_script_phases(&mut self, world: &mut World, report: &mut DriverReport) {
        if !self.authority {
            return;
        }
        self.plugin_scripts.note_failures(&report.script_errors);
        let mut host = Host {
            runtime: &mut self.runtime,
            scripts: &mut self.plugin_scripts,
            errors: &mut report.script_errors,
        };
        for phase in script_phases() {
            (phase.run)(world, &mut host, self.frame_delta as f32);
        }
    }
}
