//! What the other properties of a card hold, for a property editor whose
//! choices follow from them: the channels of the sound file that is chosen
//! one row above.
//!
//! A property editor is given its own property and no more. A panel that has
//! the values of the whole card puts them up while it renders a row
//! ([`CardValues::show`]); an editor reads them as it is made and as its value
//! is set, which is on every render of the row.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use pulsar_reflection::PropertyMetadata;

/// The properties of a card and their values, in the same order.
#[derive(Clone)]
pub struct CardValues {
    pub properties: Arc<Vec<PropertyMetadata>>,
    pub values: Rc<Vec<Box<dyn Any>>>,
}

thread_local! {
    static SHOWN: RefCell<Option<CardValues>> = const { RefCell::new(None) };
}

/// Puts back what was up before.
struct Restore(Option<CardValues>);

impl Drop for Restore {
    fn drop(&mut self) {
        SHOWN.set(self.0.take());
    }
}

impl CardValues {
    /// Render a row of this card.
    pub fn show<R>(self, render: impl FnOnce() -> R) -> R {
        let _restore = Restore(SHOWN.replace(Some(self)));
        render()
    }
}

/// The value of property `name` of the card whose row is being rendered.
/// `None` where the panel does not say, or the card has no such property.
pub fn beside<T: Clone + 'static>(name: &str) -> Option<T> {
    SHOWN.with_borrow(|shown| {
        let card = shown.as_ref()?;
        let at = card.properties.iter().position(|p| p.name == name)?;
        card.values.get(at)?.downcast_ref::<T>().cloned()
    })
}
