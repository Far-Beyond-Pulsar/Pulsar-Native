use gpui::*;
use std::rc::Rc;

use super::panel::AgentChatPanel;

impl AgentChatPanel {
    pub(super) fn hide_display_item(&self, item: &super::DisplayItem) -> bool {
        !self.show_system_prompt && matches!(item, super::DisplayItem::SystemPrompt { .. })
    }

    pub(super) fn first_visible_item(&self) -> usize {
        self.display_items
            .iter()
            .take_while(|item| self.hide_display_item(item))
            .count()
    }

    pub(crate) fn render_auto_scroll_safety_net(&mut self) -> bool {
        if !self.is_request_in_flight {
            self.auto_scroll = true;
        } else if !self.auto_scroll && self.distance_from_bottom() < px(100.0) {
            self.auto_scroll = true;
        }
        !self.auto_scroll && self.distance_from_bottom() > px(100.0)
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
                        .unwrap_or_else(|| Self::display_item_height(item));
                    size(px(0.0), h + if ix == first { px(30.) } else { px(0.) })
                })
                .chain(std::iter::once(size(px(0.0), px(24.0))))
                .collect::<Vec<_>>(),
        )
    }
}
