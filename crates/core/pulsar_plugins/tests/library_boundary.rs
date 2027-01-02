//! What the two sides of a plugin library's boundary refuse: a view of another
//! layout, registrations of another type, a library without a plugin. In a test
//! program of its own: its plugin build joins the process's one store.

use std::ffi::c_void;

use pulsar_plugins::library::{self, FfiLibrary, FfiPlugin};
use pulsar_plugins::shared::{self, attach, attach_exported, AttachError, HostPlugins};
use pulsar_plugins::{Contribution, InstalledPlugin, PluginBuilder, PluginDescriptor};

struct Probe {
    origin: &'static str,
}

impl Contribution for Probe {
    const CATEGORY: &'static str = "test.boundary";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        "probe".to_string()
    }
}

pulsar_plugins::registration!(Probe);

fn build(p: &mut PluginBuilder) {
    p.add(Probe { origin: p.origin() });
}

pulsar_plugins::inventory::submit! {
    InstalledPlugin {
        descriptor: "id = \"p.boundary\"\nname = \"Boundary\"\nroot = \"boundary_plugin\"\n",
        root: "boundary_plugin",
        build: Some(build),
    }
}

/// The addresses this copy's view hands a library that asks for `category` of
/// layout `fingerprint`.
fn handed_out(category: &str, fingerprint: u64) -> Vec<*const c_void> {
    let mut found = Vec::new();
    (shared::host().built)(category, fingerprint, &mut |raw| found.push(raw.cast()));
    found
}

#[test]
fn a_library_is_handed_only_registrations_of_its_category_and_layout() {
    let probe: &Probe = pulsar_plugins::built::<Probe>()[0];
    let address = (probe as *const Probe).cast::<c_void>();
    let layout = library::fingerprint::<Probe>();

    let found = handed_out(Probe::CATEGORY, layout);
    assert!(!found.is_empty());
    assert!(found.iter().all(|raw| *raw == address), "{found:?}");
    assert!(handed_out(Probe::CATEGORY, layout ^ 1).is_empty());
    assert!(handed_out("test.elsewhere", layout).is_empty());
}

fn no_registrations(_: &str, _: u64, _: &mut dyn FnMut(*const ())) {}

fn nothing_installed() -> &'static [PluginDescriptor] {
    &[]
}

#[test]
fn a_host_view_that_is_missing_or_of_another_layout_is_not_answered_from() {
    static OTHER_LAYOUT: HostPlugins = HostPlugins {
        abi: shared::ABI_VERSION + 1,
        built: no_registrations,
        origin_enabled: |_| false,
        is_enabled: |_| false,
        generation: || u64::MAX,
        installed: nothing_installed,
    };
    // SAFETY: null is allowed, and the table is a static.
    unsafe {
        assert_eq!(attach(std::ptr::null()), Err(AttachError::Null));
        assert_eq!(
            attach(&OTHER_LAYOUT),
            Err(AttachError::Abi {
                expected: shared::ABI_VERSION,
                found: shared::ABI_VERSION + 1,
            })
        );
        assert!(!attach_exported(std::ptr::null()));
        assert!(!attach_exported((&raw const OTHER_LAYOUT).cast()));
    }
    assert!(pulsar_plugins::installed()
        .iter()
        .any(|plugin| plugin.id == "p.boundary"));
    assert!(pulsar_plugins::origin_enabled("boundary_plugin"));
    assert_ne!(pulsar_plugins::generation(), u64::MAX);
}

#[test]
fn a_library_without_a_plugin_is_refused_where_one_is_expected() {
    let empty = FfiLibrary {
        abi: library::LIBRARY_ABI,
        plugins: std::ptr::NonNull::<FfiPlugin>::dangling().as_ptr(),
        len: 0,
    };
    // SAFETY: no plugin is read from an array of length zero.
    let refused = unsafe { library::refusals(&empty, "p.wanted") }.unwrap();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].contains("no plugin"), "{refused:?}");
    assert!(refused[0].contains("p.wanted"), "{refused:?}");
}

#[test]
fn a_library_imported_again_is_installed_once() {
    let exported = library::exported();
    for _ in 0..2 {
        // SAFETY: this copy's own export, which lives for the process.
        let imported = unsafe { library::import(&exported) }.unwrap();
        assert_eq!(imported.plugins, ["p.boundary"]);
    }
    let installed = pulsar_plugins::installed();
    assert_eq!(
        installed
            .iter()
            .filter(|plugin| plugin.id == "p.boundary")
            .count(),
        1
    );
}
