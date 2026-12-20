//! Integration tests combined into one binary.
//!
//! The test modules live in this directory; this harness links them together
//! instead of building one executable per file.

mod disk_budget_gate;
mod file_index_lock_order;
mod p2p_provider_test;
mod picker;
mod std_fs_allow_list;
mod sync_edit_gate;
mod sync_session;
mod workspace_feature_policy;
