//! The editor's list of devices and which one is selected.

use engine_state::build_config::BuildConfiguration;
use engine_state::{EngineContext, ResourceHandle};

use crate::{ConnectedDevice, Scan, THIS_DEVICE_ID};

/// The connected devices and the selection. A resource in the engine's store
/// ([`connected_devices`]), so views observe rescans and selections without
/// polling.
#[derive(Clone, Debug)]
pub struct Devices {
    devices: Vec<ConnectedDevice>,
    selected: String,
    /// The platforms still looking.
    pending: Vec<&'static str>,
    /// Each platform's last answer.
    answers: Vec<Scan>,
}

impl Default for Devices {
    fn default() -> Self {
        Self {
            devices: vec![ConnectedDevice::this_device()],
            selected: THIS_DEVICE_ID.to_owned(),
            pending: Vec::new(),
            answers: Vec::new(),
        }
    }
}

impl Devices {
    /// Every known device, this machine first.
    pub fn devices(&self) -> &[ConnectedDevice] {
        &self.devices
    }

    pub fn get(&self, id: &str) -> Option<&ConnectedDevice> {
        self.devices.iter().find(|d| d.id == id)
    }

    /// What a run of `config` goes to: the chosen device while it is
    /// connected and `config` can target it, otherwise this machine. The
    /// choice itself is kept, so a device that is plugged back in, or a
    /// configuration that targets it again, selects it again.
    pub fn target_for(&self, config: Option<&BuildConfiguration>) -> &ConnectedDevice {
        self.get(&self.selected)
            .filter(|device| device.blocker(config).is_none())
            .unwrap_or_else(|| &self.devices[0])
    }

    /// The devices other than this machine that `config` can be run on.
    pub fn others_for(&self, config: &BuildConfiguration) -> Vec<ConnectedDevice> {
        self.devices
            .iter()
            .filter(|device| !device.is_this_device() && device.blocker(Some(config)).is_none())
            .cloned()
            .collect()
    }

    /// Choose `id`; false when no such device is listed.
    pub fn select(&mut self, id: &str) -> bool {
        let known = self.get(id).is_some();
        if known {
            self.selected = id.to_owned();
        }
        known
    }

    pub fn is_scanning(&self) -> bool {
        !self.pending.is_empty()
    }

    /// What platforms could not do in their last look, to show with the list.
    pub fn problems(&self) -> impl Iterator<Item = &str> {
        self.answers
            .iter()
            .filter_map(|scan| scan.found.as_ref().err().map(String::as_str))
    }

    /// Mark a look by `sources` as started; false when one is already
    /// running. What a platform no longer among them found is dropped; the
    /// others keep their last answer until the new one arrives.
    pub fn begin_scan(&mut self, sources: &[&'static str]) -> bool {
        if self.is_scanning() {
            return false;
        }
        self.pending = sources.to_vec();
        self.answers.retain(|scan| sources.contains(&scan.source));
        self.rebuild();
        true
    }

    /// Take one platform's answer.
    pub fn add(&mut self, scan: Scan) {
        self.pending.retain(|source| *source != scan.source);
        self.answers.retain(|old| old.source != scan.source);
        self.answers.push(scan);
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let mut found: Vec<ConnectedDevice> = Vec::new();
        let listed = self
            .answers
            .iter()
            .filter_map(|scan| scan.found.as_ref().ok())
            .flatten()
            .filter(|device| !device.is_this_device());
        for device in listed {
            match found.iter_mut().find(|known| known.id == device.id) {
                Some(known) => known.absorb(device.clone()),
                None => found.push(device.clone()),
            }
        }
        found.sort_by_cached_key(|d| (d.kind, d.name.to_lowercase()));
        self.devices.truncate(1);
        self.devices.extend(found);
    }
}

/// The connected-devices resource.
///
/// # Panics
/// If the engine context is not initialised (it is, before any UI exists).
pub fn connected_devices() -> ResourceHandle<Devices> {
    EngineContext::global()
        .expect("engine initialized")
        .store
        .get_or_init::<Devices>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::tests::{config, phone};
    use engine_state::build_config::TargetPlatform;

    #[test]
    fn a_device_two_platforms_know_is_listed_once_as_the_better_informed_says() {
        let mut headset = phone();
        headset.kind = crate::DeviceKind::Quest;
        headset.name = "Meta Quest 3".into();
        headset.platforms = vec![TargetPlatform::MetaQuest];
        for order in [[phone(), headset.clone()], [headset.clone(), phone()]] {
            let mut devices = Devices::default();
            devices.begin_scan(&["a", "b"]);
            for (source, device) in ["a", "b"].into_iter().zip(order) {
                devices.add(Scan {
                    source,
                    found: Ok(vec![device]),
                });
            }
            assert_eq!(devices.devices().len(), 2, "this machine and one headset");
            let found = &devices.devices()[1];
            assert_eq!(found.name, "Meta Quest 3");
            assert_eq!(found.platforms[0], TargetPlatform::MetaQuest);
            assert!(found.platforms.contains(&TargetPlatform::AndroidAarch64));
        }
    }

    fn look(devices: &mut Devices, source: &'static str, found: Vec<ConnectedDevice>) {
        devices.begin_scan(&[source]);
        devices.add(Scan {
            source,
            found: Ok(found),
        });
    }

    #[test]
    fn the_other_devices_of_a_configuration_are_those_that_take_it() {
        let mut devices = Devices::default();
        look(&mut devices, "android", vec![phone()]);
        let android = config(&[TargetPlatform::AndroidAarch64]);
        assert_eq!(devices.others_for(&android).len(), 1);
        assert!(devices.others_for(&config(&[])).is_empty());
    }

    #[test]
    fn this_device_is_the_default() {
        assert!(Devices::default().target_for(None).is_this_device());
    }

    #[test]
    fn a_choice_the_configuration_cannot_target_falls_back_without_being_lost() {
        let mut devices = Devices::default();
        look(&mut devices, "android", vec![phone()]);
        assert!(devices.select("android:serial"));
        let android = config(&[TargetPlatform::AndroidAarch64]);
        assert_eq!(devices.target_for(Some(&android)).name, "Phone");
        assert!(devices.target_for(Some(&config(&[]))).is_this_device());
        assert_eq!(devices.target_for(Some(&android)).name, "Phone");
    }

    #[test]
    fn a_device_plugged_back_in_is_selected_again() {
        let mut devices = Devices::default();
        look(&mut devices, "android", vec![phone()]);
        devices.select("android:serial");
        let android = config(&[TargetPlatform::AndroidAarch64]);
        look(&mut devices, "android", Vec::new());
        assert!(devices.target_for(Some(&android)).is_this_device());
        look(&mut devices, "android", vec![phone()]);
        assert_eq!(devices.target_for(Some(&android)).name, "Phone");
    }

    #[test]
    fn each_platforms_devices_are_added_as_it_answers() {
        let mut devices = Devices::default();
        assert!(devices.begin_scan(&["apple", "android"]));
        assert!(!devices.begin_scan(&["android"]), "one scan at a time");
        devices.add(Scan {
            source: "android",
            found: Ok(vec![phone()]),
        });
        assert_eq!(devices.devices().len(), 2);
        assert!(devices.is_scanning());
        devices.add(Scan {
            source: "apple",
            found: Err("xcrun failed".into()),
        });
        assert!(!devices.is_scanning());
        assert_eq!(devices.devices().len(), 2);
        assert_eq!(devices.problems().collect::<Vec<_>>(), ["xcrun failed"]);
        // The next look keeps what is known until the platform answers, and
        // forgets a platform that is gone.
        devices.begin_scan(&["android"]);
        assert_eq!(devices.devices().len(), 2);
        assert_eq!(devices.problems().count(), 0);
        devices.add(Scan {
            source: "android",
            found: Ok(Vec::new()),
        });
        devices.begin_scan(&[]);
        assert_eq!(devices.devices().len(), 1);
    }
}
