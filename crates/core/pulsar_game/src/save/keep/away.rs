//! Players who are away, when their zone gives up all it has.

use std::collections::HashSet;

use super::packed::unpack;
use super::{KeepError, Keeper, SaveData};

/// So many are told of at once: they go in one cut.
const AT_ONCE: usize = 200;

impl Keeper {
    /// Some of those who left something in `level`, but for `here`, with what
    /// they left. Those it told of are gone with the next cut; ask again after
    /// it. Nobody: there is none.
    pub(super) fn away(
        &mut self,
        level: &str,
        here: &HashSet<String>,
    ) -> Result<Vec<(String, SaveData)>, KeepError> {
        let Some(number) = self.session.number(level) else {
            return Ok(Vec::new());
        };
        let prefix = format!("player/{number}/");
        if self.away.is_empty() {
            let away = &mut self.away;
            self.store.scan(&prefix, &mut |key, _| {
                away.push(key[prefix.len()..].to_owned());
            })?;
        }
        let mut told = Vec::new();
        while told.len() < AT_ONCE {
            let Some(who) = self.away.pop() else {
                break;
            };
            if here.contains(&who) {
                continue;
            }
            let key = format!("{prefix}{who}");
            if let Some(value) = self.get(&key)? {
                told.push((who, unpack(&key, &value)?));
            }
        }
        Ok(told)
    }
}
