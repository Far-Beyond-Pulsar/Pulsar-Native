use super::*;
use rust_i18n::t;

impl AgentChatPanel {
    pub(in super::super) fn import_chat(&mut self, cx: &mut Context<Self>) {
        use ui_common::file_picker::{pick, Options, Scope, Selection};
        if self.is_request_in_flight {
            return;
        }
        let Some(directory) = Self::chats_dir() else {
            return;
        };
        let provider = vfs::provider();
        let options = Options::new(Scope::Unsandboxed, Selection::files(["json"]));
        let picked = pick(t!("AgentChat.ImportChat").to_string(), options, cx);
        cx.spawn(async move |this, cx| {
            let Some(path) = picked.await.and_then(|paths| paths.into_iter().next()) else {
                return;
            };
            let _ = this.update(cx, |panel, cx| {
                use ui_common::in_task::InTask as _;
                if panel.is_request_in_flight
                    || !Arc::ptr_eq(&provider, &vfs::provider())
                    || Self::chats_dir().as_ref() != Some(&directory)
                {
                    return;
                }
                let result_directory = directory.clone();
                cx.in_task(
                    TaskDescription::new("Import AI chat", "AI chat", TaskDuration::Short),
                    move |task| -> anyhow::Result<ChatSessionFile> {
                        task.set_phase("Reading chat file");
                        let raw = engine_fs::LocalFsProvider::new().read_file(&path)?;
                        let mut chat = serde_json::from_slice::<ChatSessionFile>(&raw)?;
                        chat.id = format!("chat-{}", Self::now_epoch_nanos());
                        let serialized = serde_json::to_string_pretty(&chat)?;
                        task.set_phase("Writing project chat");
                        provider.create_dir_all(&directory)?;
                        write_chat_file(
                            &provider,
                            &directory.join(format!("{}.json", chat.id)),
                            &serialized,
                        )?;
                        Ok(chat)
                    },
                    move |panel, result, cx| match result {
                        Ok(chat) if Self::chats_dir().as_ref() == Some(&result_directory) => {
                            panel.update_chat_history_entry(&chat, cx);
                            if !panel.is_request_in_flight {
                                let id = chat.id.clone();
                                panel.apply_loaded_chat(&id, chat, cx);
                            }
                        }
                        Ok(_) => {}
                        Err(error) => tracing::warn!(%error, "Could not import chat"),
                    },
                )
                .detach();
            });
        })
        .detach();
    }
}
