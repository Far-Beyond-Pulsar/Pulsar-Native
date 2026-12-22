use gpui::*;
use std::rc::Rc;

use super::{afk::ChatMode, panel::AgentChatPanel, DisplayItem};

pub(super) const AFK_PROGRESS_HEIGHT: Pixels = px(47.);

impl AgentChatPanel {
    pub(super) fn hide_display_item(&self, item: &super::DisplayItem) -> bool {
        (!self.show_system_prompt && matches!(item, DisplayItem::SystemPrompt { .. }))
            || (self.afk_running()
                && matches!(
                    item,
                    DisplayItem::AssistantMessage { content, is_streaming: true, .. } if content.is_empty()
                ))
    }

    pub(super) fn afk_running(&self) -> bool {
        self.is_request_in_flight && self.active_mode == ChatMode::Afk
    }

    pub(super) fn first_visible_item(&self) -> usize {
        self.display_items
            .iter()
            .take_while(|item| self.hide_display_item(item))
            .count()
    }

    pub(crate) fn build_display_item_sizes(&self) -> Rc<Vec<gpui::Size<Pixels>>> {
        let first = self.first_visible_item();
        Rc::new(
            self.display_items
                .iter()
                .enumerate()
                .map(|(ix, item)| {
                    if self.hide_display_item(item) {
                        return size(px(0.), px(0.));
                    }
                    let h = self
                        .display_item_heights
                        .get(&ix)
                        .copied()
                        .unwrap_or_else(|| {
                            let images =
                                if let super::DisplayItem::UserMessage { message_index, .. } = item
                                {
                                    self.messages
                                        .get(*message_index)
                                        .map_or(0, |message| message.images.len())
                                } else {
                                    0
                                };
                            Self::display_item_height(item)
                                + super::images::TRANSCRIPT_IMAGE_HEIGHT * images as f32
                        });
                    size(px(0.0), h + if ix == first { px(30.) } else { px(0.) })
                })
                .chain(
                    self.afk_running()
                        .then(|| size(px(0.0), AFK_PROGRESS_HEIGHT)),
                )
                .chain(std::iter::once(size(px(0.0), px(24.0))))
                .collect::<Vec<_>>(),
        )
    }
}
