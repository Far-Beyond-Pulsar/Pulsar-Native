use super::*;
use rust_i18n::t;
use ui::confirm::Confirmation;

impl AgentChatPanel {
    pub(super) fn rollback_chat_to_message(
        &mut self,
        display_ix: usize,
        message_index: usize,
        cx: &mut Context<Self>,
    ) {
        if self.is_request_in_flight || display_ix >= self.display_items.len() {
            return;
        }

        self.cancel_next_steps(cx);
        self.display_items.truncate(display_ix + 1);
        self.messages.truncate(message_index + 1);
        self.reply_info.retain(|index, _| *index <= message_index);
        if self.messages.is_empty() {
            self.messages
                .push(Self::default_system_message(&self.tool_registry));
        }

        self.streaming_message_ix = None;
        self.streaming_display_item_ix = None;
        self.display_item_heights.clear();
        self.save_current_chat(cx);
        self.jump_to_bottom();
        cx.notify();
    }

    pub(super) fn fork_chat_here(
        &mut self,
        display_ix: usize,
        message_index: usize,
        cx: &mut Context<Self>,
    ) {
        if self.is_request_in_flight || display_ix >= self.display_items.len() {
            return;
        }

        self.cancel_next_steps(cx);
        self.chat_being_opened = None;
        self.remember_chat_draft(cx);
        self.display_items.truncate(display_ix + 1);
        let mut forked_messages = self.messages[..=message_index].to_vec();
        if forked_messages.is_empty() {
            forked_messages.push(Self::default_system_message(&self.tool_registry));
        }

        self.current_chat_id = format!("chat-{}", Self::now_epoch_nanos());
        self.current_chat_created_at = Self::now_epoch_secs();
        self.messages = forked_messages;
        self.restore_chat_draft(cx);
        self.reply_info.retain(|index, _| *index <= message_index);
        self.streaming_message_ix = None;
        self.streaming_display_item_ix = None;
        self.display_item_heights.clear();

        self.save_current_chat(cx);
        self.jump_to_bottom();
        cx.notify();
    }

    /// Ask before dropping every message after this one.
    pub(super) fn request_rollback_confirmation(
        &mut self,
        display_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_request_in_flight {
            return;
        }
        let Some(
            DisplayItem::UserMessage { message_index, .. }
            | DisplayItem::AssistantMessage { message_index, .. },
        ) = self.display_items.get(display_ix)
        else {
            return;
        };
        let message_index = *message_index;
        let chat = self.current_chat_id.clone();
        let what = Confirmation::new(t!("AgentChat.Rollback.Title").to_string())
            .message(t!("AgentChat.Rollback.Message").to_string())
            .ok_text(t!("AgentChat.Rollback.Rollback").to_string())
            .danger();
        self.confirm.ask(what, window, cx, move |this, _, cx| {
            // Another chat may have been opened meanwhile.
            if this.current_chat_id == chat {
                this.rollback_chat_to_message(display_ix, message_index, cx);
            }
        });
    }
}
