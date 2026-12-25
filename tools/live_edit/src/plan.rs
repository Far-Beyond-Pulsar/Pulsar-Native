//! What becomes of each function of an edited crate.
//!
//! An edited function is **redirected**: a jump at its start leads to the new
//! code, whoever calls it. That is right as long as the callers and the function
//! agree on what goes in and comes out. They do not always:
//!
//! - A closure or a future that exists holds the variables the old code put in
//!   it. The new code may expect others.
//! - A function whose arguments changed, or that returns something only the
//!   compiler has a name for (`async`, `-> impl Trait`), was called by code
//!   compiled for the old one.
//!
//! - The optimiser gave a function that only its own crate calls other arguments
//!   than it was written with ([`Library::agreed`]).
//!
//! Those are **replaced**: the old one stays as it is for whoever has it, and the
//! new code uses the new one. What uses a replaced function is itself brought in
//! again, up to functions that can be redirected.

use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::Result;
use object::{ObjectSection as _, SectionKind};
use source_changes::{Edited, EditedFunction};

use crate::image::Image;
use crate::library::Library;
use crate::link::system;

/// What to bring into one image.
#[derive(Debug, Default)]
pub struct Plan {
    pub redirected: BTreeSet<String>,
    pub replaced: BTreeSet<String>,
    /// Statics the image has or not, which it does not say. A second one beside
    /// the first would hold something else.
    pub lost: BTreeSet<String>,
}

/// Why an edit cannot go into the running program, in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal(pub String);

/// Two versions of a crate and what was edited between them.
pub struct Versions<'a> {
    /// The crate's name in code.
    pub crate_name: &'a str,
    pub old: &'a Library<'a>,
    pub new: &'a Library<'a>,
    pub edited: &'a Edited,
    /// The functions of the crate whose result only the compiler has a name for.
    pub nameless: &'a BTreeSet<(Option<String>, String)>,
    /// The program was optimised: functions can be part of their callers.
    pub optimised: bool,
}

/// How the new version is different.
pub struct Changes<'a> {
    /// The functions that do something else than before, or are new.
    pub names: BTreeSet<&'a str>,
    /// For everything with a name, the functions that use it.
    users: HashMap<&'a str, Vec<&'a str>>,
}

/// A function's name as a person reads it, with the types it is compiled for.
pub fn readable(name: &str) -> String {
    format!("{:#}", rustc_demangle::demangle(name))
}

impl Versions<'_> {
    /// Compare the two.
    pub fn changes(&self) -> Result<Changes<'_>> {
        let (old, new) = (self.old.fingerprints()?, self.new.fingerprints()?);
        let changed = new.iter().filter(|(name, prints)| {
            old.get(*name)
                .is_none_or(|old| !prints.iter().all(|print| old.contains(print)))
        });
        let mut names: BTreeSet<&str> = changed.map(|(name, _)| *name).collect();
        if !self.optimised && !self.is_loose() {
            // Without optimisation, code is of the function it was written in. What
            // else is different comes from how the compiler divided its work, and
            // does the same as before. A new one is brought in when it is used.
            names.retain(|name| self.is_edited(&readable(name)));
        }
        Ok(Changes {
            names,
            users: self.new.users()?,
        })
    }

    /// What to bring into `image`. `users` says which other crate of the program
    /// uses a function by name.
    pub fn plan(
        &self,
        changes: &Changes<'_>,
        image: &Image,
        users: &dyn Fn(&str) -> Result<Option<String>>,
    ) -> Result<Result<Plan, Refusal>> {
        if let Some(refusal) = self.copies(image) {
            return Ok(Err(refusal));
        }
        let mut open: Vec<&str> = changes.names.iter().copied().collect();
        let uses = &changes.users;
        let mut plan = Plan::default();
        while let Some(name) = open.pop() {
            if plan.redirected.contains(name) || plan.replaced.contains(name) {
                continue;
            }
            let words = readable(name);
            let entries = image.entries(name);
            let known = !entries.is_empty();
            if known && !self.old.functions.contains_key(name) && !self.is_own(&words) {
                // Another crate's, compiled for a type of this one: the program
                // has it already.
                continue;
            }
            // A jump there would redirect every function the linker found alike.
            let shared = entries.iter().any(|entry| image.is_shared(entry.address));
            // Who calls the old one goes by what the optimiser made of it.
            let agreed = self.new.agreed.contains(name) || image.agreed.contains(name);
            if known
                && !shared
                && !agreed
                && !self.has_new_shape(&words, changes.names.contains(name))
            {
                // An optimised caller can hold a copy of a short function.
                if self.optimised && entries.iter().all(|entry| entry.size < SHORT) {
                    open.extend(uses.get(name).into_iter().flatten());
                }
                plan.redirected.insert(name.to_owned());
                continue;
            }
            if known && let Some(user) = users(name)? {
                return Ok(Err(Refusal(format!(
                    "{user} uses `{words}`, and would keep the old one"
                ))));
            }
            plan.replaced.insert(name.to_owned());
            // New functions are used by changed ones only.
            if self.old.functions.contains_key(name) {
                open.extend(uses.get(name).into_iter().flatten());
            }
        }
        self.data(&mut plan)?;
        // The optimiser can also take a static apart.
        if !system::NAMES_ALL || self.optimised {
            for (name, place) in &self.old.data {
                let kind = self.old.section(place.section)?.kind();
                let is_state = matches!(kind, SectionKind::Data | SectionKind::UninitializedData);
                if is_state && image.get(name).is_none() {
                    plan.lost.insert((*name).to_owned());
                }
            }
        }
        Ok(Ok(plan))
    }

    /// Whether types may be others now in functions nobody edited.
    fn is_loose(&self) -> bool {
        let edited = &self.edited.functions;
        self.edited.constant || edited.iter().any(|function| function.new_shape)
    }

    /// Whether it is an edited function, one inside it, or one compiled for a type
    /// of its own.
    fn is_edited(&self, words: &str) -> bool {
        let mut edited = self.edited.functions.iter();
        edited.any(|function| mentions(words, function.of.as_deref(), &function.name).is_some())
    }

    /// Whether it is code of the edited crate, not of one it uses.
    fn is_own(&self, words: &str) -> bool {
        let path = words.trim_start_matches(['<', '&', '*', '(', '[']);
        path.strip_prefix(self.crate_name)
            .is_some_and(|rest| rest.starts_with("::"))
    }

    /// Whether whoever has the old function has to keep it.
    fn has_new_shape(&self, words: &str, changed: bool) -> bool {
        let edited = &self.edited.functions;
        let loose = self.is_loose();
        if words.contains("{closure") {
            return (loose && changed) || self.is_edited(words);
        }
        if edited
            .iter()
            .any(|function| function.new_shape && is_function(words, function))
        {
            return true;
        }
        loose
            && changed
            && self
                .nameless
                .iter()
                .any(|(of, name)| mentions(words, of.as_deref(), name).is_some_and(is_end_of_name))
    }

    /// Data with a name the compiler or a macro made for an edited function: a
    /// log line's description, for example. The running program keeps every other.
    fn data(&self, plan: &mut Plan) -> Result<()> {
        for (name, place) in &self.new.data {
            let Some(was) = self.old.data.get(name) else {
                continue;
            };
            if self.is_edited(&readable(name))
                && !self.new.thread_locals.contains(name)
                && self.new.fingerprint(*place, &mut HashSet::new())?
                    != self.old.fingerprint(*was, &mut HashSet::new())?
            {
                plan.replaced.insert((*name).to_owned());
            }
        }
        Ok(())
    }

    /// Whether other crates call the crate's own version of a function.
    fn is_shared(&self, function: &EditedFunction) -> bool {
        let mut names = self.old.shared.iter();
        names.any(|name| name.contains(&function.name) && is_function(&readable(name), function))
    }

    /// Whether another crate has its own copy of an edited function.
    fn copies(&self, image: &Image) -> Option<Refusal> {
        for function in &self.edited.functions {
            // The compiler lets other crates copy a short function too, and then
            // keeps none for them to call.
            let copied = function.copied || (self.optimised && !self.is_shared(function));
            if !copied {
                continue;
            }
            if self.optimised && function.public {
                return Some(Refusal(format!(
                    "the crates that use `{}` can have a copy: it is generic, inline or short",
                    function.name
                )));
            }
            let own = |name: &str| {
                self.old.functions.contains_key(name) || self.new.functions.contains_key(name)
            };
            let copy = image
                .things
                .keys()
                .filter(|name| name.contains(&function.name) && !own(name))
                .map(|name| readable(name))
                .find(|words| words.contains(self.crate_name) && is_function(words, function));
            if let Some(copy) = copy {
                return Some(Refusal(format!(
                    "another crate has a copy of its own: `{copy}`"
                )));
            }
        }
        None
    }
}

/// Below this many bytes a function can be part of its callers in an optimised
/// program, as well as there by itself.
const SHORT: u64 = 1024;

/// The rest of `words` after a function's name, when it says it anywhere.
fn mentions<'a>(words: &'a str, of: Option<&str>, name: &str) -> Option<&'a str> {
    let is_word = |character: char| character.is_alphanumeric() || character == '_';
    let mut from = 0;
    while let Some(at) = words[from..].find(name) {
        let (start, end) = (from + at, from + at + name.len());
        from = end;
        let before = &words[..start];
        let ends = !words[end..].starts_with(is_word);
        let Some(path) = before.strip_suffix("::") else {
            continue;
        };
        let owned = match of {
            Some(of) => path
                .split(|character| !is_word(character))
                .any(|word| word == of),
            None => path.ends_with(is_word),
        };
        if ends && owned {
            return Some(&words[end..]);
        }
    }
    None
}

/// Whether nothing but the types a function is compiled for follows its name.
fn is_end_of_name(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with("::<")
}

fn is_function(words: &str, function: &EditedFunction) -> bool {
    mentions(words, function.of.as_deref(), &function.name).is_some_and(is_end_of_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_function_is_found_in_its_readable_name() {
        let render = "<door::ui::Panel as gpui::Render>::render";
        assert_eq!(mentions(render, Some("Panel"), "render"), Some(""));
        assert_eq!(mentions(render, Some("Pan"), "render"), None);
        assert_eq!(mentions(render, None, "render"), None);
        let click = "<door::ui::Panel as gpui::Render>::render::{closure#0}";
        assert_eq!(
            mentions(click, Some("Panel"), "render"),
            Some("::{closure#0}")
        );
        assert!(!is_end_of_name("::{closure#0}"));
        assert_eq!(
            mentions("door::ui::shown::<u32>", None, "shown"),
            Some("::<u32>")
        );
        assert!(is_end_of_name("::<u32>"));
        // The type of a closure, as another function is compiled for it.
        let spawned = "gpui::App::spawn::<door::ui::load::{closure#0}>";
        assert!(mentions(spawned, None, "load").is_some());
        assert_eq!(mentions("door::ui::render_all", None, "render"), None);
    }
}
