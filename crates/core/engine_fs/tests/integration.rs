//! Integration tests combined into one binary.
//!
//! The test files stay beside the crate; this harness links them together
//! instead of building one executable per file.

#[path = "disk_budget_gate.rs"]
mod disk_budget_gate;

#[path = "file_index_lock_order.rs"]
mod file_index_lock_order;

#[path = "p2p_provider_test.rs"]
mod p2p_provider_test;

#[path = "picker.rs"]
mod picker;

#[path = "std_fs_allow_list.rs"]
mod std_fs_allow_list;

#[path = "sync_edit_gate.rs"]
mod sync_edit_gate;

#[path = "sync_session.rs"]
mod sync_session;

#[path = "workspace_feature_policy.rs"]
mod workspace_feature_policy;
