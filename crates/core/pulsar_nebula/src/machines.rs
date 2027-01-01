//! The machines of a cluster as events number them: 0 is this machine, and each
//! other one gets the next number the first time a build runs on it.

use nebula_proto::MachineId;
use parking_lot::Mutex;

static NAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The number of the machine called `name`.
#[cfg_attr(not(feature = "cluster"), expect(dead_code))]
pub(crate) fn id_of(name: &str) -> MachineId {
    let mut names = NAMES.lock();
    let at = names
        .iter()
        .position(|known| known == name)
        .unwrap_or_else(|| {
            names.push(name.to_owned());
            names.len() - 1
        });
    MachineId(at as u32 + 1)
}

/// The name of a machine events number; `None` for this machine or an unknown
/// number.
pub fn machine_name(machine: MachineId) -> Option<String> {
    let at = (machine.0 as usize).checked_sub(1)?;
    NAMES.lock().get(at).cloned()
}
