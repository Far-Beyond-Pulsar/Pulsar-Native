//! The systems of every installed plugin order against labels that exist, and
//! not in a cycle (`pulsar_world_registry::systems`).

use pulsar_world_registry::systems::{all_systems, order, unknown_labels};

use installed_plugins as _;

#[test]
fn every_system_orders_against_known_labels_without_a_cycle() {
    let systems = all_systems();
    assert!(!systems.is_empty(), "no plugin registers a system");
    assert_eq!(unknown_labels(&systems), Vec::<String>::new());
    let (_, problems) = order(&systems);
    assert!(problems.is_empty(), "{problems:?}");
}
