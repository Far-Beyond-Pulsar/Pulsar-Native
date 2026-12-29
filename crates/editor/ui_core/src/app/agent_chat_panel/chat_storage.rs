mod import;

use super::*;
use agent_chat_core::ChatRole;
use agent_chat_tools::ToolRegistry;
use editor_task_queue::{TaskDescription, TaskDuration};
use engine_fs::{virtual_fs as vfs, FsChangeKind, FsProvider};
use engine_state;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

// Keep the active write in the FIFO until it is durable, so a chat opened
// immediately after a save can still read the newest snapshot.
static CHAT_SAVES: Mutex<VecDeque<PendingSave>> = Mutex::new(VecDeque::new());

// A queued task can be cancelled before its closure runs. Release the FIFO
// in that case and on panic so the next save can start a fresh worker.
struct SaveDrain(bool);

impl Drop for SaveDrain {
    fn drop(&mut self) {
        if self.0 {
            CHAT_SAVES.lock().expect("queue not poisoned").clear();
        }
    }
}

struct PendingSave {
    provider: Arc<dyn FsProvider>,
    path: PathBuf,
    chat: Arc<ChatSessionFile>,
}

fn pending_chat(path: &Path) -> Option<Arc<ChatSessionFile>> {
    let provider = vfs::provider();
    CHAT_SAVES
        .lock()
        .expect("queue not poisoned")
        .iter()
        .rev()
        .find(|save| save.path == path && Arc::ptr_eq(&save.provider, &provider))
        .map(|save| save.chat.clone())
}

/// Read and parse one chat file. Blocking: call from a background thread.
fn read_chat_file(path: &Path) -> Option<ChatSessionFile> {
    if let Some(chat) = pending_chat(path) {
        return Some((*chat).clone());
    }
    let raw = vfs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn queue_chat_save(provider: Arc<dyn FsProvider>, path: PathBuf, chat: ChatSessionFile) {
    let mut saves = CHAT_SAVES.lock().expect("queue not poisoned");
    let start_worker = saves.is_empty();
    saves.push_back(PendingSave {
        provider,
        path,
        chat: Arc::new(chat),
    });
    drop(saves);
    if !start_worker {
        return;
    }

    let mut drain = SaveDrain(true);
    editor_task_queue::global().submit(
        TaskDescription::new("Save AI chats", "AI chat", TaskDuration::Short),
        move |task| {
            let drain = &mut drain;
            let mut failure = None;
            loop {
                let (provider, path, chat) = {
                    let saves = CHAT_SAVES.lock().expect("queue not poisoned");
                    let save = saves.front().expect("the drain owns the nonempty queue");
                    (save.provider.clone(), save.path.clone(), save.chat.clone())
                };
                task.set_phase("Serializing chat");
                let result = serde_json::to_string_pretty(&*chat)
                    .map_err(anyhow::Error::from)
                    .and_then(|serialized| {
                        task.set_phase("Writing chat file");
                        let dir = path.parent().expect("chat path has a parent");
                        provider.create_dir_all(dir)?;
                        write_chat_file(&provider, &path, &serialized)
                    });
                if let Err(error) = result {
                    let error = format!("Could not save chat to {}: {error}", path.display());
                    tracing::warn!("{error}");
                    failure = Some(error);
                }
                let mut saves = CHAT_SAVES.lock().expect("queue not poisoned");
                saves.pop_front();
                if saves.is_empty() {
                    drain.0 = false;
                    return failure.map_or(Ok(()), Err);
                }
            }
        },
    );
}

impl AgentChatPanel {
    pub(super) fn chats_dir() -> Option<PathBuf> {
        let project_root = engine_state::get_project_path().map(PathBuf::from)?;
        Some(project_root.join(".pulsar").join("chats"))
    }

    pub(super) fn ensure_chats_dir() -> Option<PathBuf> {
        let dir = Self::chats_dir()?;
        if vfs::create_dir_all(&dir).is_ok() {
            Some(dir)
        } else {
            None
        }
    }

    /// Where the chat `chat_id` is stored. `None` for an id that is not a
    /// plain file name (see [`is_valid_chat_id`]): ids also come from file
    /// contents, and must never name a path outside the chats folder.
    pub(super) fn chat_file_path(chat_id: &str) -> Option<PathBuf> {
        if !is_valid_chat_id(chat_id) {
            tracing::warn!("Refusing chat id {chat_id:?}: not a plain file name");
            return None;
        }
        Some(Self::chats_dir()?.join(format!("{chat_id}.json")))
    }

    pub(super) fn now_epoch_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    pub(super) fn now_epoch_nanos() -> u128 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    }

    pub(super) fn normalize_role(role: &str) -> ChatRole {
        match role {
            "user" => ChatRole::User,
            "assistant" => ChatRole::Assistant,
            "system" => ChatRole::System,
            "tool" => ChatRole::Tool,
            "agent_event" => ChatRole::AgentEvent,
            _ => ChatRole::Assistant,
        }
    }

    /// Build the system-prompt `DisplayItem` that heads every chat.
    /// `is_outdated` is true when the stored message differs from the current default.
    pub(super) fn system_prompt_display_item(content: &str, current_default: &str) -> DisplayItem {
        DisplayItem::SystemPrompt {
            content: content.to_string(),
            is_expanded: false,
            is_outdated: content != current_default,
        }
    }

    /// Replace the stored system message with the current default and refresh the card.
    pub(super) fn apply_system_prompt_update(&mut self, cx: &mut Context<Self>) {
        let new_msg = Self::default_system_message(&self.tool_registry);
        // Update provider history
        if let Some(msg) = self
            .messages
            .iter_mut()
            .find(|m| m.role == ChatRole::System)
        {
            msg.content = new_msg.content.clone();
        }
        // Refresh the card at the top of display_items
        if let Some(DisplayItem::SystemPrompt {
            content,
            is_outdated,
            ..
        }) = self.display_items.first_mut()
        {
            *content = new_msg.content;
            *is_outdated = false;
        }
        self.display_item_heights.remove(&0);
        self.save_current_chat(cx);
        cx.notify();
    }

    pub(super) fn default_system_message(tool_registry: &ToolRegistry) -> ChatMessage {
        let tool_docs = tool_registry.system_prompt_section();
        let content = format!(
            "You are an AI assistant integrated into Pulsar, a software development environment.\n\
Use your tools whenever they help answer the user's question.\n\
Tool usage is displayed automatically in the UI — do not narrate or repeat tool call details in your text responses.\n\
    For file operations call query_open_editors first and use the exact file_path it returns.\n\
    Use cd to change the AI working directory, list_files to inspect directories, and tree for bounded recursive directory views.\n\n\
## Task Tracking\n\
Use task_list_read and task_list_update to maintain a task list for any multi-step work. \
Read it at the start of complex tasks and update it as steps complete. \
The list is injected into every turn so you stay oriented even after context compaction.\n\n\
{tool_docs}\n\n\
Plugin-provided tools are discovered dynamically via query_plugin_tools — call that first whenever you want to edit a file.\n\
Plugin-provided tool execution should use call_plugin_tool with an explicit file_path and plugin_id for reliable, unambiguous routing.\n\n\
## Tool approvals\n\
Some tools require the user's approval before they run; an approval card appears in the chat. \
If a tool call is denied, do not retry it — adapt your approach or ask the user."
        );
        ChatMessage {
            role: ChatRole::System,
            content,
            images: Vec::new(),
            tool_call_id: None,
            tool_calls: vec![],
        }
    }

    pub(super) fn inferred_chat_title(messages: &[ChatMessage]) -> String {
        if let Some(user_message) = messages.iter().find(|m| m.role == ChatRole::User) {
            let title = user_message.content.trim();
            let title = if title.is_empty() {
                user_message
                    .images
                    .first()
                    .map_or("New conversation", |image| image.name.as_str())
            } else {
                title
            };
            title.chars().take(60).collect()
        } else {
            "New conversation".to_string()
        }
    }

    pub(super) fn read_chat_index() -> Vec<ChatHistoryEntry> {
        let Some(dir) = Self::ensure_chats_dir() else {
            return Vec::new();
        };

        let mut entries = Vec::new();
        let Ok(files) = vfs::list_dir(&dir) else {
            return entries;
        };

        for file in files {
            let path = dir.join(&file.name);
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }

            // The entry's id is the file's name, not the id written inside
            // it: the id is what the chat is opened and saved by, so it must
            // be the file it came from, never a path of the file's choosing.
            let Some(id) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .filter(|stem| is_valid_chat_id(stem))
                .map(str::to_string)
            else {
                continue;
            };

            let Ok(raw) = vfs::read_to_string(&path) else {
                continue;
            };
            let Ok(chat) = serde_json::from_str::<ChatSessionFile>(&raw) else {
                continue;
            };

            entries.push(ChatHistoryEntry {
                id,
                title: chat.title,
                updated_at: chat.updated_at,
            });
        }

        entries.sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
        entries
    }

    pub(super) fn save_current_chat(&mut self, cx: &mut Context<Self>) {
        if self.current_chat_id.is_empty() {
            return;
        }

        let Some(project_root) = &self.loaded_chat_project_root else {
            return;
        };
        let path = project_root
            .join(".pulsar")
            .join("chats")
            .join(format!("{}.json", self.current_chat_id));

        // Snapshot display items: strip ephemeral state and SystemPrompt (reconstructed on load).
        let persisted_display_items: Vec<DisplayItem> = self
            .display_items
            .iter()
            .filter(|item| !matches!(item, DisplayItem::SystemPrompt { .. }))
            .map(|item| match item {
                DisplayItem::AssistantMessage {
                    content,
                    message_index,
                    ..
                } => DisplayItem::AssistantMessage {
                    content: content.clone(),
                    message_index: *message_index,
                    is_streaming: false,
                },
                DisplayItem::ThinkingBlock {
                    content,
                    started_at_ms,
                    finished_at_ms,
                    ..
                } => DisplayItem::ThinkingBlock {
                    content: content.clone(),
                    is_expanded: false, // always collapsed on disk
                    is_done: true,
                    started_at_ms: *started_at_ms,
                    finished_at_ms: *finished_at_ms,
                },
                DisplayItem::SubagentInvocation {
                    subagent_id,
                    name,
                    task,
                    steps,
                    started_at_ms,
                    finished_at_ms,
                    status,
                    ..
                } => DisplayItem::SubagentInvocation {
                    subagent_id: subagent_id.clone(),
                    name: name.clone(),
                    task: task.clone(),
                    steps: steps.clone(),
                    is_expanded: false, // always collapsed on disk
                    status: *status,
                    started_at_ms: *started_at_ms,
                    finished_at_ms: *finished_at_ms,
                },
                other => other.clone(),
            })
            .collect();

        let payload = ChatSessionFile {
            id: self.current_chat_id.clone(),
            title: Self::inferred_chat_title(&self.messages),
            created_at: self.current_chat_created_at,
            updated_at: Self::now_epoch_secs(),
            messages: self
                .messages
                .iter()
                .map(|m| PersistedChatMessage {
                    role: match m.role {
                        ChatRole::User => "user",
                        ChatRole::Assistant => "assistant",
                        ChatRole::System => "system",
                        ChatRole::Tool => "tool",
                        ChatRole::AgentEvent => "agent_event",
                    }
                    .to_string(),
                    content: m.content.clone(),
                    images: m.images.clone(),
                })
                .collect(),
            display_items: persisted_display_items,
            next_steps: self.next_steps.cards(&self.current_chat_id).to_vec(),
            reply_info: self.reply_info.clone(),
        };

        self.update_chat_history_entry(&payload, cx);
        queue_chat_save(self.chat_storage_provider.clone(), path, payload);
    }

    fn update_chat_history_entry(&mut self, chat: &ChatSessionFile, cx: &mut Context<Self>) {
        self.chat_history_entries
            .retain(|entry| entry.id != chat.id);
        self.chat_history_entries.push(ChatHistoryEntry {
            id: chat.id.clone(),
            title: chat.title.clone(),
            updated_at: chat.updated_at,
        });
        self.chat_history_entries
            .sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
        self.chat_history_list.update(cx, |list, cx| {
            list.set_items(self.chat_history_entries.clone(), cx);
        });
    }

    pub(super) fn load_chat_session(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        if self.is_request_in_flight {
            return;
        }
        let Some(path) = Self::chat_file_path(chat_id) else {
            return;
        };
        self.cancel_next_steps(cx);
        let chat_id = chat_id.to_string();
        self.chat_being_opened = Some(chat_id.clone());
        cx.spawn(async move |this, cx| {
            editor_task_queue::tracked(
                TaskDescription::new("Open AI chat", "AI chat", TaskDuration::Short),
                async move {
                    let chat = cx
                        .background_executor()
                        .spawn(async move { read_chat_file(&path) })
                        .await;
                    cx.update(|cx| {
                        let _ = this.update(cx, |panel, cx| {
                            if panel.chat_being_opened.as_deref() != Some(chat_id.as_str()) {
                                return;
                            }
                            panel.chat_being_opened = None;
                            if let Some(chat) = chat.filter(|_| !panel.is_request_in_flight) {
                                panel.remember_chat_draft(cx);
                                panel.apply_loaded_chat(&chat_id, chat, cx);
                                panel.restore_chat_draft(cx);
                            }
                        });
                    });
                },
            )
            .await;
        })
        .detach();
    }

    /// Install a chat read from disk as the current one (UI thread, no I/O).
    fn apply_loaded_chat(&mut self, chat_id: &str, chat: ChatSessionFile, cx: &mut Context<Self>) {
        // The id the chat was opened by (a checked file name), not the one
        // written inside the file.
        self.current_chat_id = chat_id.to_string();
        self.image_previews.borrow_mut().clear();
        self.image_status = None;
        self.current_chat_created_at = chat.created_at;
        self.next_steps.restore(chat_id, chat.next_steps);
        self.reply_info = chat.reply_info;
        self.display_item_heights.clear();
        self.streaming_display_item_ix = None;

        let messages: Vec<ChatMessage> = chat
            .messages
            .into_iter()
            .map(|m| ChatMessage {
                role: Self::normalize_role(&m.role),
                content: m.content,
                images: m.images,
                tool_call_id: None,
                tool_calls: vec![],
            })
            .collect();

        // Use saved display items if present; reconstruct from messages for old files.
        // Either way, strip any stale SystemPrompt card — we rebuild it below.
        let mut display_items: Vec<DisplayItem> = if !chat.display_items.is_empty() {
            chat.display_items
                .into_iter()
                .filter(|item| !matches!(item, DisplayItem::SystemPrompt { .. }))
                .collect()
        } else {
            messages
                .iter()
                .enumerate()
                .filter_map(|(ix, m)| match m.role {
                    ChatRole::User => Some(DisplayItem::UserMessage {
                        content: m.content.clone(),
                        message_index: ix,
                    }),
                    ChatRole::Assistant => Some(DisplayItem::AssistantMessage {
                        content: m.content.clone(),
                        message_index: ix,
                        is_streaming: false,
                    }),
                    _ => None,
                })
                .collect()
        };

        // Always prepend a fresh system-prompt card.
        let current_default = Self::default_system_message(&self.tool_registry);
        let stored_content = messages
            .iter()
            .find(|m| m.role == ChatRole::System)
            .map(|m| m.content.as_str())
            .unwrap_or("");
        display_items.insert(
            0,
            Self::system_prompt_display_item(stored_content, &current_default.content),
        );

        self.display_items = display_items;
        self.messages = messages;
        if self.messages.is_empty() {
            self.messages
                .push(Self::default_system_message(&self.tool_registry));
        }

        self.jump_to_bottom();
        cx.notify();
    }

    pub(super) fn start_new_chat(&mut self, cx: &mut Context<Self>) {
        if self.is_request_in_flight {
            return;
        }
        self.cancel_next_steps(cx);
        self.chat_being_opened = None;
        self.remember_chat_draft(cx);
        self.current_chat_id = format!("chat-{}", Self::now_epoch_nanos());
        self.image_previews.borrow_mut().clear();
        self.image_status = None;
        self.current_chat_created_at = Self::now_epoch_secs();
        self.reply_info.clear();
        self.display_item_heights.clear();
        self.streaming_display_item_ix = None;
        let system_msg = Self::default_system_message(&self.tool_registry);
        self.display_items = vec![DisplayItem::SystemPrompt {
            content: system_msg.content.clone(),
            is_expanded: false,
            is_outdated: false,
        }];
        self.messages = vec![system_msg];
        self.restore_chat_draft(cx);
        self.save_current_chat(cx);
        self.jump_to_bottom();
        cx.notify();
    }

    pub(super) fn remember_chat_draft(&mut self, cx: &App) {
        let text = self.prompt_input.read(cx).text().to_string();
        if text.is_empty() {
            self.drafts.remove(&self.current_chat_id);
        } else {
            self.drafts.insert(self.current_chat_id.clone(), text);
        }
    }

    pub(super) fn restore_chat_draft(&self, cx: &mut App) {
        let value = self
            .drafts
            .get(&self.current_chat_id)
            .cloned()
            .unwrap_or_default();
        let input = self.prompt_input.clone();
        let window = self.parent_window_handle;
        cx.defer(move |cx| {
            let _ = cx.update_window(window, |_, window, cx| {
                input.update(cx, |input, cx| input.set_value(&value, window, cx));
            });
        });
    }

    pub(super) fn bootstrap_chat_storage(&mut self, cx: &mut Context<Self>) {
        // The root is recorded now so `maybe_reload_chats_from_disk` does not
        // start a second scan while this one runs. The scan (every chat file
        // is read and parsed) and the latest chat's load run off the UI thread.
        let root = engine_state::get_project_path().map(PathBuf::from);
        self.loaded_chat_project_root = root.clone();
        self.chat_storage_provider = vfs::provider();
        cx.spawn(async move |this, cx| {
            editor_task_queue::tracked(
                TaskDescription::new("Load AI chats", "AI chat", TaskDuration::Short),
                async move {
                    let (entries, latest) = cx
                        .background_executor()
                        .spawn(async move {
                            let entries = AgentChatPanel::read_chat_index();
                            let latest = entries.first().and_then(|entry| {
                                let path = AgentChatPanel::chat_file_path(&entry.id)?;
                                Some((entry.id.clone(), read_chat_file(&path)?))
                            });
                            (entries, latest)
                        })
                        .await;
                    cx.update(|cx| {
                        let _ = this.update(cx, |panel, cx| {
                            if panel.loaded_chat_project_root != root {
                                return; // a newer bootstrap owns the panel
                            }
                            panel.chat_history_entries = entries.clone();
                            panel.chat_history_list.update(cx, |list, cx| {
                                list.set_items(entries, cx);
                            });
                            // Never replace a chat the user already started.
                            if panel.is_request_in_flight || !panel.current_chat_id.is_empty() {
                                return;
                            }
                            match latest {
                                Some((id, chat)) => panel.apply_loaded_chat(&id, chat, cx),
                                None => panel.start_new_chat(cx),
                            }
                        });
                    });
                },
            )
            .await;
        })
        .detach();
    }

    pub(super) fn maybe_reload_chats_from_disk(&mut self, cx: &mut Context<Self>) {
        let current_root = engine_state::get_project_path().map(PathBuf::from);
        if self.is_request_in_flight {
            if self.afk_running()
                && self.loaded_chat_project_root != current_root
                && self.cancel_tx.is_some()
            {
                self.stop_request(cx);
            }
            return;
        }

        if self.loaded_chat_project_root != current_root {
            self.current_chat_id.clear();
            self.messages = vec![Self::default_system_message(&self.tool_registry)];
            self.display_items.clear();
            self.display_item_heights.clear();
            self.image_previews.borrow_mut().clear();
            self.image_drafts.clear();
            self.drafts.clear();
            self.image_status = None;
            self.bootstrap_chat_storage(cx);
        }
    }

    // Allowed std::fs: the destination is a path the user picked in a native
    // save dialog on this machine, not a project file.
    #[expect(clippy::disallowed_methods)]
    pub(super) fn export_current_chat(&self) {
        let Some(path) = Self::chat_file_path(&self.current_chat_id) else {
            return;
        };
        let raw = if let Some(chat) = pending_chat(&path) {
            let Ok(raw) = serde_json::to_string_pretty(&*chat) else {
                return;
            };
            raw
        } else {
            let Ok(raw) = vfs::read_to_string(&path) else {
                return;
            };
            raw
        };

        let file = rfd::FileDialog::new()
            .set_file_name(format!(
                "{}.json",
                Self::inferred_chat_title(&self.messages)
            ))
            .add_filter("JSON Chat Files", &["json"])
            .add_filter("All Files", &["*"])
            .save_file();

        if let Some(save_path) = file {
            if let Err(error) = std::fs::write(&save_path, raw) {
                tracing::warn!("Could not export chat to {}: {error}", save_path.display());
            }
        }
    }
}

/// Whether `id` may name a chat file: non-empty, ASCII letters, digits, `-`
/// and `_` only. Ids are read back from file contents and from imported
/// files, so anything else (a separator, `..`, a drive letter) could make a
/// crafted chat file name a path outside the chats folder.
pub(super) fn is_valid_chat_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Write `contents` to `path` atomically, so a crash or a full disk mid-write
/// cannot leave a truncated chat behind. A remote or P2P provider has no
/// atomic replace yet and writes directly.
fn write_chat_file(
    provider: &Arc<dyn FsProvider>,
    path: &Path,
    contents: &str,
) -> anyhow::Result<()> {
    if provider.is_remote() {
        provider.write_file(path, contents.as_bytes())?;
    } else {
        provider.write_file_atomically(path, contents.as_bytes())?;
    }
    if Arc::ptr_eq(provider, &vfs::provider()) {
        engine_fs::emit(path, FsChangeKind::Modified);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_valid_chat_id;

    #[test]
    fn chat_ids_are_plain_file_names() {
        assert!(is_valid_chat_id("chat-1699999999999999999"));
        assert!(is_valid_chat_id("Chat_01"));
        for bad in [
            "",
            ".",
            "..",
            "../layout",
            "a/b",
            "a\\b",
            "C:",
            "chat.json",
            "chat 1",
            "chät",
            "chat\0",
        ] {
            assert!(!is_valid_chat_id(bad), "{bad:?} must be refused");
        }
    }
}
