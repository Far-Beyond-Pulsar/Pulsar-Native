#![expect(clippy::disallowed_methods)]

mod disk_budget_gate;
mod file_index_concurrent_refresh;
mod file_index_lock_order;
mod p2p_provider_test;
mod picker;
#[path = "../source_walk/mod.rs"]
mod source_walk;
mod sync_edit_gate;
mod sync_session;
mod whole_files_gate;
mod workspace_feature_policy;
