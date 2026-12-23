use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use super::*;

/// Every string [`AgentChatPanel::static_str`] has handed out.
static INTERNED: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);

impl AgentChatPanel {
    /// This text as a `&'static str`, for provider metadata that is only known
    /// at run time. The same text is kept once: a list of models is fetched
    /// again every time the panel asks, and always says the same.
    pub(super) fn static_str(value: String) -> &'static str {
        let mut interned = INTERNED.lock().unwrap_or_else(PoisonError::into_inner);
        let interned = interned.get_or_insert_default();
        if let Some(known) = interned.get(value.as_str()) {
            return known;
        }
        let kept: &'static str = Box::leak(value.into_boxed_str());
        interned.insert(kept);
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::AgentChatPanel;

    #[test]
    fn the_same_text_is_kept_once() {
        let first = AgentChatPanel::static_str("a-model".to_string());
        let again = AgentChatPanel::static_str("a-model".to_string());
        assert_eq!(first, "a-model");
        assert!(std::ptr::eq(first, again));
        assert_ne!(AgentChatPanel::static_str("another".to_string()), first);
    }
}
