//! What a device is, and whether a build configuration may target it.

use engine_state::build_config::{BuildConfiguration, TargetPlatform};

/// The id of the machine the editor runs on.
pub const THIS_DEVICE_ID: &str = "this-device";

/// What kind of device a target is. The kind decides its icon and how a built
/// game is shipped to it. The order is the order devices are listed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeviceKind {
    /// The machine the editor runs on.
    ThisDevice,
    /// An Android device reachable through `adb`.
    Android,
    /// A running Android emulator.
    AndroidEmulator,
    /// A Meta Quest headset reachable through `adb`.
    Quest,
    /// A booted iOS Simulator.
    IosSimulator,
    /// A physical iPhone or iPad.
    IosDevice,
}

/// Whether a connected device can take a build at all, whatever is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Readiness {
    #[default]
    Ready,
    /// Android: this computer has not been allowed on the device.
    Unauthorized,
    /// Connected but not answering.
    Offline,
    /// Apple devices take builds only from a Mac.
    NeedsMac,
}

/// Why a device cannot be chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocker {
    NotReady(Readiness),
    /// The device did not say what it runs.
    UnknownPlatform,
    /// The configuration builds for none of the device's platforms; this is
    /// the one to check.
    PlatformNotChecked(TargetPlatform),
}

/// A device a build can be run on or shipped to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectedDevice {
    /// Stable across rescans: `this-device`, `android:<serial>`,
    /// `ios:<udid>`, `ios-sim:<udid>`.
    pub id: String,
    /// A phone's model, a simulator's name, or "This device".
    pub name: String,
    pub kind: DeviceKind,
    /// The platforms it runs, the one it prefers first.
    pub platforms: Vec<TargetPlatform>,
    /// The serial or UDID the ship tool takes (`adb -s`, `simctl`).
    pub serial: Option<String>,
    /// A second line: the ABI, or the simulator's runtime.
    pub detail: String,
    pub readiness: Readiness,
}

impl ConnectedDevice {
    /// The machine the editor runs on. It is always the first entry.
    pub fn this_device() -> Self {
        let platform = TargetPlatform::host();
        Self {
            id: THIS_DEVICE_ID.to_owned(),
            name: "This device".to_owned(),
            kind: DeviceKind::ThisDevice,
            platforms: platform.into_iter().collect(),
            serial: None,
            detail: platform.map(|p| p.label().to_owned()).unwrap_or_default(),
            readiness: Readiness::Ready,
        }
    }

    /// Take in what another platform said about this same device (the same id):
    /// it runs the platforms of both, and is named and drawn as the platform
    /// that knows it better says (a headset among the Android devices).
    pub(crate) fn absorb(&mut self, other: ConnectedDevice) {
        let mut rest = other;
        if rest.kind == DeviceKind::Quest && self.kind == DeviceKind::Android {
            std::mem::swap(self, &mut rest);
        }
        for platform in rest.platforms {
            if !self.platforms.contains(&platform) {
                self.platforms.push(platform);
            }
        }
    }

    pub fn is_this_device(&self) -> bool {
        self.kind == DeviceKind::ThisDevice
    }

    /// The platform of `config` this device would be given: the one it
    /// prefers among those checked. `None` when it takes none of them, and for
    /// this machine under a configuration that names no platform.
    pub fn platform_for(&self, config: &BuildConfiguration) -> Option<TargetPlatform> {
        self.platforms
            .iter()
            .copied()
            .find(|platform| config.platforms.contains(platform))
    }

    /// Why `config`'s platform checkboxes (or the device itself) rule this
    /// device out, if they do. A configuration with no platform checked means
    /// "this machine"; a remote device needs one of its platforms checked.
    /// With no configuration there is nothing to ship, so only this machine
    /// is open.
    pub fn blocker(&self, config: Option<&BuildConfiguration>) -> Option<Blocker> {
        if self.readiness != Readiness::Ready {
            return Some(Blocker::NotReady(self.readiness));
        }
        match config {
            None if self.is_this_device() => None,
            Some(config) if self.is_this_device() && config.platforms.is_empty() => None,
            Some(config) if self.platform_for(config).is_some() => None,
            _ => Some(match self.platforms.first() {
                Some(&platform) => Blocker::PlatformNotChecked(platform),
                None => Blocker::UnknownPlatform,
            }),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn config(platforms: &[TargetPlatform]) -> BuildConfiguration {
        let mut config = BuildConfiguration::new("test");
        config.platforms = platforms.to_vec();
        config
    }

    pub(crate) fn phone() -> ConnectedDevice {
        ConnectedDevice {
            id: "android:serial".into(),
            name: "Phone".into(),
            kind: DeviceKind::Android,
            platforms: vec![TargetPlatform::AndroidAarch64, TargetPlatform::AndroidArmv7],
            serial: Some("serial".into()),
            detail: "arm64-v8a".into(),
            readiness: Readiness::Ready,
        }
    }

    #[test]
    fn no_platform_checked_means_this_machine_only() {
        let none = config(&[]);
        assert_eq!(ConnectedDevice::this_device().blocker(Some(&none)), None);
        assert_eq!(
            phone().blocker(Some(&none)),
            Some(Blocker::PlatformNotChecked(TargetPlatform::AndroidAarch64))
        );
    }

    #[test]
    fn a_device_takes_any_platform_it_runs_and_prefers_its_first() {
        let old = config(&[TargetPlatform::AndroidArmv7]);
        assert_eq!(phone().blocker(Some(&old)), None);
        let both = config(&[TargetPlatform::AndroidArmv7, TargetPlatform::AndroidAarch64]);
        assert_eq!(
            phone().platform_for(&both),
            Some(TargetPlatform::AndroidAarch64)
        );
        let other = config(&[TargetPlatform::AndroidX86_64, TargetPlatform::IosAarch64]);
        assert!(phone().blocker(Some(&other)).is_some());
    }

    #[test]
    fn this_machine_is_ruled_out_by_a_configuration_for_something_else() {
        if TargetPlatform::host().is_none() {
            return;
        }
        let host = ConnectedDevice::this_device();
        let android = config(&[TargetPlatform::AndroidAarch64]);
        assert!(host.blocker(Some(&android)).is_some());
        assert_eq!(host.blocker(None), None);
        assert!(phone().blocker(None).is_some());
    }

    #[test]
    fn a_device_that_is_not_ready_stays_ruled_out() {
        let mut locked = phone();
        locked.readiness = Readiness::Unauthorized;
        assert_eq!(
            locked.blocker(Some(&config(&[TargetPlatform::AndroidAarch64]))),
            Some(Blocker::NotReady(Readiness::Unauthorized))
        );
    }
}
