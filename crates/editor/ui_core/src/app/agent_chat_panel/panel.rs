use agent_chat_core::{ChatMessage, ProviderCrate, ProviderEntry, ProviderRegistry};
use agent_chat_tools::ToolRegistry;
use gpui::*;
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, RwLock},
};
use ui::{
    dock::{DockArea, DockItem, Panel, PanelEvent, TabPanel},
    dropdown::SearchableList,
    input::InputState,
    scroll::ScrollbarState,
    VirtualListScrollHandle,
};

use super::types::*;

pub struct AgentChatPanel {
    pub(crate) dock_area: Entity<DockArea>,
    pub(crate) center_tabs: Entity<TabPanel>,
    pub(crate) parent_window_handle: AnyWindowHandle,
    pub(crate) focus_handle: FocusHandle,
    pub(super) suggestion_focus: FocusHandle,
    pub(crate) messages_scroll_handle: VirtualListScrollHandle,
    pub(crate) messages_scroll_state: ScrollbarState,
    pub(crate) prompt_input: Entity<InputState>,
    pub(super) chat_history_entries: Vec<ChatHistoryEntry>,
    pub(crate) chat_history_list: Entity<SearchableList<ChatHistoryEntry>>,
    pub(crate) provider_catalog: Vec<ProviderDefinition>,
    pub(super) provider_generation: u64,
    /// Saved connections made from provider templates.
    pub(crate) provider_instances: Vec<agent_chat_core::ProviderInstanceConfig>,
    pub(crate) provider_registry: ProviderRegistry,
    pub(crate) provider_states: HashMap<String, ProviderState>,
    pub(super) model_discovery: HashMap<String, super::provider_selection::ModelDiscovery>,
    pub(crate) provider_entries: HashMap<String, ProviderEntry>,
    pub(crate) crate_instances: Vec<Box<dyn ProviderCrate>>,
    pub(crate) tool_registry: ToolRegistry,
    pub(crate) plugin_bridge: Option<Arc<RwLock<plugin_manager::PluginToolBridge>>>,
    pub(crate) current_chat_id: String,
    pub(crate) current_chat_created_at: u64,
    pub(super) chat_storage_provider: Arc<dyn engine_fs::FsProvider>,
    pub(crate) loaded_chat_project_root: Option<PathBuf>,
    pub(crate) active_provider_ix: usize,
    pub(crate) active_model_ix: usize,
    pub(crate) is_request_in_flight: bool,
    pub(crate) streaming_message_ix: Option<usize>,
    pub(crate) streaming_display_item_ix: Option<usize>,
    pub(crate) pending_rollback_confirm_ix: Option<usize>,
    /// Waiters for tool approvals the worker is blocked on, keyed by call id;
    /// the approval cards resolve them.
    pub(super) pending_tool_approvals: HashMap<String, super::stream_event::ApprovalWaiter>,
    pub(super) mode: super::afk::ChatMode,
    pub(super) active_mode: super::afk::ChatMode,
    pub(super) afk_retries: u64,
    pub(crate) messages: Vec<ChatMessage>,
    pub(crate) display_items: Vec<DisplayItem>,
    pub(crate) display_item_heights: HashMap<usize, Pixels>,
    pub(crate) cancel_tx: Option<smol::channel::Sender<()>>,
    pub(crate) pending_subagent_events: VecDeque<serde_json::Value>,
    pub(crate) is_processing_subagent_event: bool,
    pub(crate) processing_subagent_id: Option<String>,

    pub(super) show_jump_to_bottom: bool,
    pub(super) panel_width: Pixels,
    pub(super) history_open: Option<bool>,
    pub(super) avatar_url: Option<String>,
    pub(super) avatar_image: Option<Arc<RenderImage>>,
    pub(super) next_steps: super::next_steps::NextSteps,
    pub(super) reply_info: HashMap<usize, ReplyInfo>,
    pub(super) reply_started: Option<std::time::Instant>,
    pub(super) avatar_watch: Option<Task<()>>,
    pub(super) copied_message: Option<(String, usize)>,
    pub(super) show_system_prompt: bool,
    pub(super) chat_being_opened: Option<String>,
    pub(super) drafts: HashMap<String, String>,
    pub(super) image_drafts: HashMap<String, Vec<agent_chat_core::ChatImage>>,
    pub(super) image_previews: std::cell::RefCell<HashMap<u64, Arc<gpui::Image>>>,
    pub(super) image_status: Option<String>,
    pub(super) image_batches: usize,
    pub(crate) _subscriptions: Vec<Subscription>,
}

impl AgentChatPanel {
    pub(crate) fn refresh_open_editor_snapshot(&self, cx: &App) {
        let mut snapshot = Vec::new();
        let mut global_index = 0usize;

        fn visit_item(
            item: &DockItem,
            snapshot: &mut Vec<crate::app::open_editors::OpenEditorInfo>,
            global_index: &mut usize,
            cx: &App,
        ) {
            match item {
                DockItem::Split { items, .. } => {
                    for child in items {
                        visit_item(child, snapshot, global_index, cx);
                    }
                }
                DockItem::Tabs { view, .. } => {
                    let active_local = view.read(cx).active_tab_index();
                    let panels = view.read(cx).all_panels();
                    for (local_ix, panel) in panels.into_iter().enumerate() {
                        let panel_name = panel.panel_name(cx).to_string();
                        let tab_name = panel
                            .tab_name(cx)
                            .map(|name| name.to_string())
                            .unwrap_or_else(|| panel_name.clone());
                        let file_path = panel.panel_file_path(cx).map(|p| p.display().to_string());
                        snapshot.push(crate::app::open_editors::OpenEditorInfo {
                            index: *global_index,
                            panel_name,
                            tab_name,
                            is_active: active_local == Some(local_ix),
                            file_path,
                        });
                        *global_index += 1;
                    }
                }
                DockItem::Tiles { .. } | DockItem::Panel { .. } => {}
            }
        }

        let items = {
            let dock = self.dock_area.read(cx);
            dock.items().clone()
        };
        visit_item(&items, &mut snapshot, &mut global_index, cx);
        crate::app::open_editors::set_snapshot(snapshot);
    }

    pub(crate) fn open_path_in_default_editor(
        &self,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let center_tabs = self.center_tabs.clone();
        let project_path = engine_state::get_project_path().map(PathBuf::from);
        let update_result = cx.update_window(self.parent_window_handle, |_root, window, cx| {
            let pm_lock = plugin_manager::global()
                .ok_or_else(|| "Global plugin manager not available".to_string())?;
            let mut pm = pm_lock.write();

            pm.set_project_root(project_path);
            super::super::refresh_plugin_editor_settings(&mut pm);
            let panel = pm
                .create_editor_for_file(&path, window, cx)
                .map_err(|err| err.to_string())?;

            center_tabs.update(cx, |tabs, cx| {
                tabs.add_panel(panel, window, cx);
            });
            Ok::<(), String>(())
        });

        match update_result {
            Ok(Ok(())) => {
                self.refresh_open_editor_snapshot(cx);
                Ok(())
            }
            Ok(Err(err)) => Err(format!("Failed to open file {:?}: {}", path, err)),
            Err(err) => Err(format!(
                "Failed to update parent window during OpenFile: {}",
                err
            )),
        }
    }

    pub(crate) fn activate_open_editor_by_global_index(
        &self,
        target_index: usize,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        fn find_and_activate(
            item: &DockItem,
            current_index: &mut usize,
            target_index: usize,
            window: &mut Window,
            cx: &mut App,
        ) -> bool {
            match item {
                DockItem::Split { items, .. } => {
                    for child in items {
                        if find_and_activate(child, current_index, target_index, window, cx) {
                            return true;
                        }
                    }
                    false
                }
                DockItem::Tabs { view, .. } => {
                    let panels = view.read(cx).all_panels();
                    for (local_ix, _panel) in panels.into_iter().enumerate() {
                        if *current_index == target_index {
                            view.update(cx, |tab_panel, cx| {
                                tab_panel.set_active_tab(local_ix, window, cx);
                            });
                            return true;
                        }
                        *current_index += 1;
                    }
                    false
                }
                DockItem::Tiles { .. } | DockItem::Panel { .. } => false,
            }
        }

        let dock_area = self.dock_area.clone();
        let update_result = cx.update_window(self.parent_window_handle, |_root, window, cx| {
            let items = {
                let dock = dock_area.read(cx);
                dock.items().clone()
            };
            let mut current_index = 0usize;
            find_and_activate(&items, &mut current_index, target_index, window, cx)
        });

        match update_result {
            Ok(true) => {
                self.refresh_open_editor_snapshot(cx);
                Ok(())
            }
            Ok(false) => Err(format!(
                "ActivateOpenEditor index out of range: {}",
                target_index
            )),
            Err(err) => Err(format!(
                "Failed to update parent window during ActivateOpenEditor: {}",
                err
            )),
        }
    }
}

impl EventEmitter<PanelEvent> for AgentChatPanel {}

impl Focusable for AgentChatPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Panel for AgentChatPanel {
    fn panel_name(&self) -> &'static str {
        "agent_chat"
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        "Agent Chat".into_any_element()
    }

    fn closable(&self, _cx: &App) -> bool {
        false
    }

    fn dump(&self, _cx: &App) -> ui::dock::PanelState {
        ui::dock::PanelState::new(self)
    }
}
