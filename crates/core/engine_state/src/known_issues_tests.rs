use super::*;

const SPARK: &str = "NVIDIA RTX Spark N1X (6144-core Blackwell RTX GPU)";

fn advised(manufacturer: &'static str, name: &str, arch: &str) -> bool {
    advice_for(&[(manufacturer, name.to_owned())], arch).is_some()
}

fn profile(gpu_brand: &str, driver: &str, os: &str, backend: &str) -> HardwareProfile {
    HardwareProfile {
        backend: backend.into(),
        backend_alternatives: Vec::new(),
        manufacturer: "NVIDIA".into(),
        gpu_brand: gpu_brand.into(),
        driver: driver.into(),
        os: os.into(),
        arch: "x86_64".into(),
    }
}

fn warned(profile: &HardwareProfile) -> bool {
    (matching_issues(profile, "0.1.0").iter())
        .any(|issue| issue.id == "vulkan-crashes-nvidia-spark")
}

#[test]
fn every_spark_device_is_told_to_use_direct3d_12() {
    let found = advice_for(&[("NVIDIA", SPARK.to_owned())], "aarch64").expect("advice");
    assert_eq!(found.avoid, BackendPreference::Vulkan);
    assert_eq!(found.instead, BackendPreference::Dx12);
    assert!(advised("NVIDIA", "nvidia rtx spark", "aarch64"));
    assert!(advised("NVIDIA", "NVIDIA N1X", "aarch64"));
    // An engine built for x64 that Windows on ARM emulates.
    assert!(advised("NVIDIA", SPARK, "x86_64"));
    // A name nobody has seen yet, on Windows on ARM.
    assert!(advised("NVIDIA", "NVIDIA Graphics Device", "aarch64"));
}

#[test]
fn other_cards_are_left_alone() {
    assert!(!advised("NVIDIA", "NVIDIA GeForce RTX 4090", "x86_64"));
    assert!(!advised(
        "NVIDIA",
        "NVIDIA GeForce RTX 5090 Laptop GPU",
        "x86_64"
    ));
    assert!(!advised("Other", "Qualcomm Adreno X1", "aarch64"));
    assert!(!advised(
        "Other",
        "Microsoft Basic Render Driver",
        "aarch64"
    ));
    assert!(advice_for(&[], "aarch64").is_none());
}

#[test]
fn a_spark_device_is_found_among_other_cards() {
    let cards = [
        ("Other", "Microsoft Basic Render Driver".to_owned()),
        ("NVIDIA", SPARK.to_owned()),
    ];
    assert!(advice_for(&cards, "x86_64").is_some());
}

#[test]
fn the_warning_fits_every_driver_and_only_vulkan_on_windows() {
    for driver in ["621.47", "32.0.16.2140", "700.00", "N/A", ""] {
        assert!(warned(&profile(SPARK, driver, "Windows 11", "Vulkan")));
    }
    assert!(!warned(&profile(
        SPARK,
        "621.47",
        "Windows 11",
        "Backends(DX12)"
    )));
    assert!(!warned(&profile(SPARK, "621.47", "Ubuntu 24.04", "Vulkan")));
}

/// `advice` reads neither the driver nor the engine version, so an entry it
/// uses may not depend on them, and it has to name two real APIs.
#[test]
fn an_entry_that_changes_the_api_holds_for_every_version() {
    for issue in database()
        .iter()
        .filter(|issue| issue.use_backend.is_some())
    {
        assert!(matches!(issue.driver.as_str(), "" | "*"), "{}", issue.id);
        assert!(issue.engine_version.min_inclusive.is_none());
        assert!(issue.engine_version.max_exclusive.is_none());
        let instead = BackendPreference::parse(issue.use_backend.as_deref().unwrap());
        let avoid = BackendPreference::parse(&issue.backend.to_ascii_lowercase());
        assert_ne!(instead, BackendPreference::Auto);
        assert_ne!(avoid, BackendPreference::Auto);
        assert_ne!(avoid, instead);
    }
}
