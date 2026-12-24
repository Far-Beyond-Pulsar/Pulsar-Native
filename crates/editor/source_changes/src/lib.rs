//! What an edit of Rust source changes, and whether the running program can take
//! it.
//!
//! A patch brings new code to data that stays as it is. So an edit can be
//! patched in when all it changes is what functions do: their bodies, functions
//! added or removed, imports, and constants no type depends on. Everything else
//! may change what the data in the game looks like, or what the engine was told
//! about the game when it started, and needs a new start.
//!
//! The comparison is by item and not by line, so formatting and comments change
//! nothing. Each version of a file is reduced to its *outline*: the file without
//! what may change freely. Two versions with one outline differ in nothing else.
//! What this does not know stays in the outline, so a doubt is a new start.
//!
//! [`compare`] is for a game's own code. [`compare_program`] is for a crate the
//! running program itself is made of (`tools/live_edit`): there every function is
//! redirected where it stands, so it also says which ones were edited.
//!
//! It depends on nothing of the engine: `tools/live_edit` is built apart from it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use proc_macro2::{Group, TokenStream, TokenTree};
use quote::ToTokens as _;
use syn::visit::Visit;
use syn::{ImplItem, Item};

/// The Rust files of a game: path below `src/`, and text.
pub type Sources = BTreeMap<PathBuf, String>;

/// What changed between two versions of the sources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Nothing the compiler sees.
    Nothing,
    /// Only what functions do.
    Code,
    /// Something a running game cannot take, in words.
    Restart(String),
    /// A file is not Rust at the moment: the compiler says what is wrong.
    Broken,
}

/// What changed between two versions of a crate the running program is made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProgramChange {
    /// Nothing the compiler sees.
    Nothing,
    /// Only what functions do: these.
    Code(Edited),
    /// Something a running program cannot take, in words.
    Restart(String),
    /// A file is not Rust at the moment: the compiler says what is wrong.
    Broken,
}

/// The functions an edit changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Edited {
    pub functions: Vec<EditedFunction>,
    /// A constant changed, so what functions keep between two calls (a future's
    /// variables) may have another size in functions nobody edited.
    pub constant: bool,
}

/// One edited function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditedFunction {
    /// The type its `impl` is for.
    pub of: Option<String>,
    pub name: String,
    /// Whoever calls it was compiled for something this edit may have changed:
    /// its arguments, or a value only the compiler has a name for (`async`,
    /// `-> impl Trait`). The old one has to stay for them.
    pub new_shape: bool,
    /// Other crates can have a copy of their own: it is generic or `#[inline]`.
    pub copied: bool,
    /// Other crates can call it by name.
    pub public: bool,
}

/// Compare the sources the running game was built from, patches included, with
/// what they are `now`.
pub fn compare(running: &Sources, now: &Sources) -> Change {
    if running == now {
        return Change::Nothing;
    }
    if let Some(why) = files_differ(running, now) {
        return Change::Restart(why);
    }
    let (Some(before), Some(after)) = (outlines(running, Rules::Game), outlines(now, Rules::Game))
    else {
        return Change::Broken;
    };
    let mut changed = false;
    for (path, after) in &after {
        // A patch holds the whole crate, so every value the crate itself keeps
        // would start over with it.
        if let Some(name) = &after.keeps {
            return Change::Restart(format!(
                "`{name}` in {} would start over in a patch",
                path.display()
            ));
        }
        let before = &before[path];
        if let Some(name) = before.first_difference(after) {
            return Change::Restart(format!("{name} in {} changed", path.display()));
        }
        changed |= before.free != after.free;
    }
    match constants(&before, &after) {
        Err(why) => Change::Restart(why),
        Ok(constant) if constant || changed => Change::Code,
        Ok(_) => Change::Nothing,
    }
}

/// Compare the sources of a crate of the running program, patches included, with
/// what they are `now`.
pub fn compare_program(running: &Sources, now: &Sources) -> ProgramChange {
    if running == now {
        return ProgramChange::Nothing;
    }
    if let Some(why) = files_differ(running, now) {
        return ProgramChange::Restart(why);
    }
    // Most files are as they were, and a crate can have hundreds.
    let edited = |sources: &Sources| -> Sources {
        let differs = |path: &PathBuf| running[path] != now[path];
        let edited = sources.iter().filter(|(path, _)| differs(path));
        edited
            .map(|(path, text)| (path.clone(), text.clone()))
            .collect()
    };
    let (running, now) = (edited(running), edited(now));
    let (Some(before), Some(after)) = (
        outlines(&running, Rules::Program),
        outlines(&now, Rules::Program),
    ) else {
        return ProgramChange::Broken;
    };
    let mut edited = Edited::default();
    let mut other = false;
    for (path, after) in &after {
        let before = &before[path];
        if let Some(name) = before.first_difference(after) {
            return ProgramChange::Restart(format!("{name} in {} changed", path.display()));
        }
        other |= before.free != after.free;
        for (key, function) in &after.functions {
            let Some(was) = before.functions.get(key) else {
                other = true;
                continue;
            };
            if was == function {
                continue;
            }
            let new_shape = function.nameless || was.signature != function.signature;
            if was.signature != function.signature && function.visibility == Visible::Everywhere {
                return ProgramChange::Restart(format!(
                    "the arguments or the result of the function {} in {} changed, and other \
                     crates may call it",
                    key.name,
                    path.display()
                ));
            }
            edited.functions.push(EditedFunction {
                of: key.of.clone(),
                name: key.name.clone(),
                new_shape,
                copied: function.copied,
                public: function.visibility != Visible::Crate,
            });
        }
        other |= before.functions.len() != after.functions.len();
    }
    match constants(&before, &after) {
        Err(why) => return ProgramChange::Restart(why),
        Ok(constant) => edited.constant = constant,
    }
    if edited.functions.is_empty() && !edited.constant && !other {
        ProgramChange::Nothing
    } else {
        ProgramChange::Code(edited)
    }
}

/// The functions whose result has a type only the compiler has a name for:
/// what their `impl` is for, and their name.
pub fn nameless_functions(sources: &Sources) -> BTreeSet<(Option<String>, String)> {
    outlines(sources, Rules::Program)
        .into_iter()
        .flatten()
        .flat_map(|(_, outline)| outline.functions)
        .filter(|(_, function)| function.nameless)
        .map(|(key, _)| (key.of, key.name))
        .collect()
}

fn files_differ(running: &Sources, now: &Sources) -> Option<String> {
    let new = now.keys().find(|path| !running.contains_key(*path));
    let gone = running.keys().find(|path| !now.contains_key(*path));
    new.map(|path| format!("{} is a new file", path.display()))
        .or_else(|| gone.map(|path| format!("{} is gone", path.display())))
}

/// Whether a constant changed; an error when a type may depend on one that did.
fn constants(
    before: &BTreeMap<&PathBuf, Outline>,
    after: &BTreeMap<&PathBuf, Outline>,
) -> Result<bool, String> {
    let mut changed = false;
    let depended_on: BTreeSet<&String> =
        after.values().flat_map(|outline| &outline.words).collect();
    for (path, after) in after {
        for (name, value) in &after.constants {
            let same = before[path].constants.get(name) == Some(value);
            if same {
                continue;
            }
            if depended_on.contains(name) {
                return Err(format!(
                    "the constant {name} in {} changed, and a type may depend on it",
                    path.display()
                ));
            }
            changed = true;
        }
        changed |= before[path].constants.len() != after.constants.len();
    }
    Ok(changed)
}

fn outlines(sources: &Sources, rules: Rules) -> Option<BTreeMap<&PathBuf, Outline>> {
    sources
        .iter()
        .map(|(path, text)| Some((path, Outline::of(&syn::parse_file(text).ok()?, rules))))
        .collect()
}

/// Whose code it is, which decides what may change freely.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Rules {
    /// A game's: its patch is a new copy of the whole crate, and the engine calls
    /// a class's functions through a table.
    #[default]
    Game,
    /// The program's own: a patch holds single functions, and each is redirected
    /// where it stands.
    Program,
}

/// Where a function stands. The place among those of one name tells apart what
/// `cfg` or modules keep apart.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    of: Option<String>,
    name: String,
    place: usize,
}

/// Who can call a function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Visible {
    Crate,
    /// Through a trait: whoever calls that trait's function.
    Trait,
    Everywhere,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Function {
    signature: String,
    body: String,
    visibility: Visible,
    /// Its result has a type only the compiler has a name for.
    nameless: bool,
    copied: bool,
}

/// A file without what may change freely.
#[derive(Debug, Default)]
struct Outline {
    /// What a running game depends on: a name for a person, and the tokens.
    fixed: Vec<(String, String)>,
    /// What may change, in tokens: only to know whether it did.
    free: Vec<String>,
    /// Constants, which are free while no type depends on them.
    constants: BTreeMap<String, String>,
    /// Every name in `fixed`.
    words: BTreeSet<String>,
    /// A value the crate keeps while it runs.
    keeps: Option<String>,
    rules: Rules,
    /// The functions whose bodies may change, by [`Rules::Program`].
    functions: BTreeMap<Key, Function>,
}

/// The `impl` a function is in.
#[derive(Clone, Copy)]
struct Within<'a> {
    of: &'a str,
    of_trait: bool,
    generic: bool,
}

impl Outline {
    fn of(file: &syn::File, rules: Rules) -> Self {
        let mut outline = Self {
            rules,
            ..Self::default()
        };
        if rules == Rules::Game {
            let mut kept = Kept(None);
            kept.visit_file(file);
            outline.keeps = kept.0;
        }
        for attribute in &file.attrs {
            if !attribute.path().is_ident("doc") {
                outline.fix("an attribute".to_owned(), attribute);
            }
        }
        outline.items(&file.items);
        outline
    }

    /// The first thing that is not the same in `other`.
    fn first_difference<'a>(&'a self, other: &'a Self) -> Option<&'a str> {
        let pairs = self.fixed.iter().zip(&other.fixed);
        let differing = pairs
            .filter(|(before, after)| before != after)
            .map(|(_, after)| after.0.as_str())
            .next();
        differing.or_else(|| {
            let (shorter, longer) = if self.fixed.len() < other.fixed.len() {
                (self, other)
            } else {
                (other, self)
            };
            Some(longer.fixed.get(shorter.fixed.len())?.0.as_str())
        })
    }

    fn fix(&mut self, name: String, tokens: &impl quote::ToTokens) {
        let tokens = undocumented(tokens.to_token_stream());
        words(tokens.clone(), &mut self.words);
        self.fixed.push((name, tokens.to_string()));
    }

    fn free(&mut self, tokens: &impl quote::ToTokens) {
        self.free.push(tokens.to_token_stream().to_string());
    }

    fn items(&mut self, items: &[Item]) {
        for item in items {
            match item {
                // Nothing of a test is in the program.
                Item::Mod(item) if only_tests(&item.attrs) => self.free(item),
                Item::Fn(item) if only_tests(&item.attrs) => self.free(item),
                Item::Use(item) => self.free(item),
                Item::Const(item) => self.constant(&item.ident, item),
                Item::Fn(item) => match self.rules {
                    Rules::Game => self.function(&item.sig, &item.attrs, &item.block, item),
                    Rules::Program => {
                        self.own_function(&item.sig, &item.attrs, &item.vis, &item.block, None)
                    }
                },
                Item::Mod(item) => match &item.content {
                    Some((_, items)) if plain(&item.attrs) => {
                        self.fix(format!("the module {}", item.ident), &item.ident);
                        self.items(items);
                    }
                    _ => self.fix(format!("the module {}", item.ident), item),
                },
                Item::Impl(item) => self.implementation(item),
                Item::Struct(item) => self.fix(format!("the struct {}", item.ident), item),
                Item::Enum(item) => self.fix(format!("the enum {}", item.ident), item),
                Item::Trait(item) => self.fix(format!("the trait {}", item.ident), item),
                Item::Type(item) => self.fix(format!("the type {}", item.ident), item),
                Item::Static(item) => self.fix(format!("the static {}", item.ident), item),
                Item::Macro(item) => self.fix("a macro".to_owned(), item),
                other => self.fix("an item".to_owned(), other),
            }
        }
    }

    fn constant(&mut self, name: &syn::Ident, item: &impl quote::ToTokens) {
        // `const _: () = ..` holds a check or a registration.
        if name == "_" {
            return self.fix("an unnamed constant".to_owned(), item);
        }
        let value = item.to_token_stream().to_string();
        self.constants.insert(name.to_string(), value);
    }

    /// The engine calls a class's behaviour, and the methods scripts see,
    /// through what [`pulsar_hot_code`] redirects. Other traits' functions are
    /// called through tables that keep the old ones (`Drop`, `Default`, any
    /// `dyn Trait`).
    ///
    /// [`pulsar_hot_code`]: https://docs.rs/pulsar_hot_code
    fn implementation(&mut self, item: &syn::ItemImpl) {
        let of = item.self_ty.to_token_stream().to_string();
        let behaviour = match &item.trait_ {
            None => true,
            Some((_, of_trait, _)) => of_trait
                .segments
                .last()
                .is_some_and(|name| name.ident == "Class"),
        };
        if self.rules == Rules::Program {
            return self.own_implementation(item, &of);
        }
        if !behaviour {
            return self.fix(format!("a trait of {of}"), item);
        }
        let mut head = item.clone();
        head.items.clear();
        head.attrs
            .retain(|attribute| !attribute.path().is_ident("doc"));
        // A block of nothing but plain functions may come and go.
        let mut inside = Self::default();
        for item in &item.items {
            match item {
                ImplItem::Fn(item) => {
                    inside.function(&item.sig, &item.attrs, &item.block, item);
                }
                ImplItem::Const(item) => inside.constant(&item.ident, item),
                other => inside.fix(format!("a part of {of}"), other),
            }
        }
        if head.attrs.is_empty() && item.trait_.is_none() && inside.fixed.is_empty() {
            self.free(&head);
        } else {
            self.fix(format!("the methods of {of}"), &head);
        }
        self.fixed.append(&mut inside.fixed);
        self.free.append(&mut inside.free);
        self.constants.append(&mut inside.constants);
        self.words.append(&mut inside.words);
    }

    /// An `impl` of the program's own code. Every function in it is called where
    /// it stands, so those of traits may change too.
    fn own_implementation(&mut self, item: &syn::ItemImpl, of: &str) {
        let name = match &*item.self_ty {
            syn::Type::Path(ty) => ty.path.segments.last().map(|name| name.ident.to_string()),
            _ => None,
        };
        let within = Within {
            of: name.as_deref().unwrap_or_default(),
            of_trait: item.trait_.is_some(),
            generic: is_generic(&item.generics),
        };
        let mut head = item.clone();
        head.items.clear();
        head.attrs
            .retain(|attribute| !attribute.path().is_ident("doc"));
        let fixed = self.fixed.len();
        for part in &item.items {
            match part {
                ImplItem::Fn(part) => {
                    if within.of_trait {
                        // The table of a trait's functions has a place for each.
                        self.fix(format!("a trait of {of}"), &part.sig.ident);
                    }
                    self.own_function(&part.sig, &part.attrs, &part.vis, &part.block, Some(within));
                }
                ImplItem::Const(part) if !within.of_trait => self.constant(&part.ident, part),
                other => self.fix(format!("a part of {of}"), other),
            }
        }
        if head.attrs.is_empty() && !within.of_trait && self.fixed.len() == fixed {
            self.free(&head);
        } else {
            self.fix(format!("the methods of {of}"), &head);
        }
    }

    fn own_function(
        &mut self,
        signature: &syn::Signature,
        attributes: &[syn::Attribute],
        visibility: &syn::Visibility,
        body: &syn::Block,
        within: Option<Within<'_>>,
    ) {
        let name = signature.ident.to_string();
        let what = format!("the function {name}");
        let mut declares = Declares(false);
        declares.visit_block(body);
        // What constants are worth is worked out from a `const fn`.
        let known = attributes
            .iter()
            .all(|attribute| is_plain(attribute) || only_wraps(attribute));
        if declares.0 || !known || signature.constness.is_some() {
            self.fix(what.clone(), signature);
            for attribute in attributes {
                self.fix(what.clone(), attribute);
            }
            return self.fix(what, body);
        }
        for attribute in attributes.iter().filter(|a| only_wraps(a)) {
            self.fix(what.clone(), attribute);
        }
        // The value of a static stays the running program's.
        let mut statics = Statics(Vec::new());
        statics.visit_block(body);
        for item in statics.0 {
            self.fix(format!("a static of {what}"), item);
        }
        let inline = attributes.iter().any(|attribute| {
            let never = || {
                attribute
                    .parse_args::<syn::Ident>()
                    .is_ok_and(|how| how == "never")
            };
            attribute.path().is_ident("inline") && !never()
        });
        let mut nameless = Nameless(signature.asyncness.is_some());
        nameless.visit_return_type(&signature.output);
        let visible = match (within, visibility) {
            (Some(within), _) if within.of_trait => Visible::Trait,
            (_, syn::Visibility::Public(_)) => Visible::Everywhere,
            _ => Visible::Crate,
        };
        let function = Function {
            signature: signature.to_token_stream().to_string(),
            body: undocumented(body.to_token_stream()).to_string(),
            visibility: visible,
            nameless: nameless.0,
            copied: inline
                || within.is_some_and(|within| within.generic)
                || is_generic(&signature.generics)
                || signature.inputs.iter().any(|input| {
                    let mut nameless = Nameless(false);
                    nameless.visit_fn_arg(input);
                    nameless.0
                }),
        };
        let mut key = Key {
            of: within.map(|within| within.of.to_owned()),
            name,
            place: 0,
        };
        while self.functions.contains_key(&key) {
            key.place += 1;
        }
        self.functions.insert(key, function);
    }

    fn function(
        &mut self,
        signature: &syn::Signature,
        attributes: &[syn::Attribute],
        body: &syn::Block,
        whole: &impl quote::ToTokens,
    ) {
        let name = format!("the function {}", signature.ident);
        let mut declares = Declares(false);
        declares.visit_block(body);
        if declares.0 {
            return self.fix(name, whole);
        }
        if plain(attributes) {
            return self.free(whole);
        }
        // What scripts and Blueprints were told of it stays.
        let reflected =
            |attribute: &syn::Attribute| {
                attribute.path().segments.last().is_some_and(|name| {
                    name.ident == "reflect_method" || name.ident == "world_method"
                })
            };
        if attributes
            .iter()
            .all(|attribute| reflected(attribute) || is_plain(attribute))
        {
            for attribute in attributes.iter().filter(|a| reflected(a)) {
                self.fix(name.clone(), attribute);
            }
            self.fix(name, signature);
            return self.free(body);
        }
        self.fix(name, whole);
    }
}

/// Whether the item is compiled for tests only.
fn only_tests(attributes: &[syn::Attribute]) -> bool {
    attributes.iter().any(|attribute| {
        let test = attribute
            .path()
            .segments
            .last()
            .is_some_and(|name| name.ident == "test");
        let only = attribute.path().is_ident("cfg")
            && matches!(&attribute.meta, syn::Meta::List(list) if list.tokens.to_string() == "test");
        test || only
    })
}

/// Whether an attribute leaves the function what it says it is: it is compiled
/// only sometimes, or runs something around the body.
fn only_wraps(attribute: &syn::Attribute) -> bool {
    const WRAP: [&str; 6] = [
        "cfg",
        "track_caller",
        "function",
        "instrument",
        "reflect_method",
        "world_method",
    ];
    attribute
        .path()
        .segments
        .last()
        .is_some_and(|name| WRAP.iter().any(|wrap| name.ident == wrap))
}

/// Whether there is a copy of the code for each type it is used with.
fn is_generic(generics: &syn::Generics) -> bool {
    generics
        .params
        .iter()
        .any(|parameter| !matches!(parameter, syn::GenericParam::Lifetime(_)))
}

/// Whether nothing but the compiler reads these attributes.
fn plain(attributes: &[syn::Attribute]) -> bool {
    attributes.iter().all(is_plain)
}

fn is_plain(attribute: &syn::Attribute) -> bool {
    const PLAIN: [&str; 9] = [
        "doc", "allow", "expect", "warn", "deny", "inline", "cold", "must_use", "rustfmt",
    ];
    attribute
        .path()
        .segments
        .first()
        .is_some_and(|name| PLAIN.iter().any(|plain| name.ident == plain))
}

/// `tokens` without doc comments, which are attributes by now.
fn undocumented(tokens: TokenStream) -> TokenStream {
    let is_doc = |token: &TokenTree| {
        matches!(token, TokenTree::Group(group)
            if group.stream().to_string().starts_with("doc "))
    };
    let mut kept: Vec<TokenTree> = Vec::new();
    for token in tokens {
        if is_doc(&token)
            && matches!(kept.last(), Some(TokenTree::Punct(mark)) if mark.as_char() == '#')
        {
            kept.pop();
            continue;
        }
        kept.push(match token {
            TokenTree::Group(group) => {
                let inside = undocumented(group.stream());
                TokenTree::Group(Group::new(group.delimiter(), inside))
            }
            other => other,
        });
    }
    kept.into_iter().collect()
}

fn words(tokens: TokenStream, into: &mut BTreeSet<String>) {
    for token in tokens {
        match token {
            TokenTree::Group(group) => words(group.stream(), into),
            TokenTree::Ident(name) => {
                into.insert(name.to_string());
            }
            _ => {}
        }
    }
}

/// Whether a function's body declares what the engine or the data may know of.
struct Declares(bool);

impl<'ast> Visit<'ast> for Declares {
    fn visit_item(&mut self, item: &'ast Item) {
        if !matches!(
            item,
            Item::Fn(_) | Item::Use(_) | Item::Const(_) | Item::Static(_)
        ) {
            self.0 = true;
        }
        syn::visit::visit_item(self, item);
    }
}

/// Finds the statics a function declares.
struct Statics<'ast>(Vec<&'ast syn::ItemStatic>);

impl<'ast> Visit<'ast> for Statics<'ast> {
    fn visit_item_static(&mut self, item: &'ast syn::ItemStatic) {
        self.0.push(item);
    }
}

/// Finds `impl Trait` in a type.
struct Nameless(bool);

impl<'ast> Visit<'ast> for Nameless {
    fn visit_type_impl_trait(&mut self, _: &'ast syn::TypeImplTrait) {
        self.0 = true;
    }
}

/// Finds a value the crate keeps: a static that can change, or a thread local.
struct Kept(Option<String>);

impl<'ast> Visit<'ast> for Kept {
    fn visit_item_static(&mut self, item: &'ast syn::ItemStatic) {
        let fixed = matches!(item.mutability, syn::StaticMutability::None) && is_constant(&item.ty);
        if !fixed {
            self.0.get_or_insert_with(|| item.ident.to_string());
        }
    }

    fn visit_macro(&mut self, item: &'ast syn::Macro) {
        let Some(name) = item.path.segments.last() else {
            return;
        };
        if name.ident == "thread_local" || name.ident == "lazy_static" {
            self.0.get_or_insert_with(|| format!("{}!", name.ident));
        }
    }
}

/// Whether a value of type `ty` cannot change once it is made.
fn is_constant(ty: &syn::Type) -> bool {
    const FIXED: [&str; 17] = [
        "bool", "char", "str", "f32", "f64", "i8", "i16", "i32", "i64", "i128", "isize", "u8",
        "u16", "u32", "u64", "u128", "usize",
    ];
    match ty {
        syn::Type::Reference(ty) => is_constant(&ty.elem),
        syn::Type::Array(ty) => is_constant(&ty.elem),
        syn::Type::Slice(ty) => is_constant(&ty.elem),
        syn::Type::Paren(ty) => is_constant(&ty.elem),
        syn::Type::Group(ty) => is_constant(&ty.elem),
        syn::Type::Tuple(ty) => ty.elems.iter().all(is_constant),
        syn::Type::Path(ty) => FIXED.iter().any(|fixed| ty.path.is_ident(fixed)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOOR: &str = r#"
        use pulsar::prelude::*;

        const SPEED: f32 = 2.0;
        const ROWS: usize = 4;

        #[pulsar::class]
        pub struct Door {
            #[property]
            pub open: f32,
            grid: [f32; ROWS],
        }

        impl Class for Door {
            fn tick(&mut self, _cx: &mut Cx, delta: f32) {
                self.open += SPEED * delta;
            }
        }

        impl Default for Door {
            fn default() -> Self {
                Self { open: 0.0, grid: [0.0; ROWS] }
            }
        }

        #[pulsar::methods]
        impl Door {
            #[reflect_method]
            pub fn is_open(&self) -> bool {
                self.open > 0.5
            }
        }

        fn eased(value: f32) -> f32 {
            value
        }
    "#;

    fn sources(text: &str) -> Sources {
        Sources::from([(PathBuf::from("door.rs"), text.to_owned())])
    }

    fn edit(from: &str, to: &str) -> Change {
        assert!(DOOR.contains(from), "{from}");
        compare(&sources(DOOR), &sources(&DOOR.replace(from, to)))
    }

    fn restarts(change: Change, naming: &str) {
        match change {
            Change::Restart(why) => assert!(why.contains(naming), "{why}"),
            other => panic!("{other:?}, expected a restart for {naming}"),
        }
    }

    #[test]
    fn what_functions_do_can_be_patched() {
        assert_eq!(edit("SPEED * delta", "SPEED * delta * 3.0"), Change::Code);
        assert_eq!(edit("self.open > 0.5", "self.open > 0.9"), Change::Code);
        assert_eq!(edit("            value\n", "value * value"), Change::Code);
        // A new helper, its signature, a new lifecycle function, an import.
        assert_eq!(
            edit(
                "fn eased(value: f32)",
                "fn half(v: f32) -> f32 { v / 2.0 }\nfn eased(value: f32)"
            ),
            Change::Code
        );
        assert_eq!(
            edit("eased(value: f32)", "eased(value: f32, _by: u8)"),
            Change::Code
        );
        assert_eq!(
            edit(
                "impl Class for Door {",
                "impl Class for Door { fn begin_play(&mut self, _: &mut Cx) {}"
            ),
            Change::Code
        );
        assert_eq!(
            edit(
                "use pulsar::prelude::*;",
                "use pulsar::prelude::*; use pulsar::scene::Name;"
            ),
            Change::Code
        );
        assert_eq!(
            edit(
                "fn eased",
                "impl Door { fn close(&mut self) { self.open = 0.0; } }\nfn eased"
            ),
            Change::Code
        );
    }

    #[test]
    fn a_constant_can_be_patched_unless_a_type_depends_on_it() {
        assert_eq!(edit("SPEED: f32 = 2.0", "SPEED: f32 = 5.0"), Change::Code);
        restarts(edit("ROWS: usize = 4", "ROWS: usize = 8"), "ROWS");
    }

    #[test]
    fn formatting_and_comments_change_nothing() {
        assert_eq!(
            edit("pub open: f32,", "/// How far.\n pub open: f32,"),
            Change::Nothing
        );
        assert_eq!(
            edit("self.open += SPEED", "// Faster.\n   self.open   += SPEED"),
            Change::Nothing
        );
    }

    #[test]
    fn what_the_data_or_the_engine_depends_on_needs_a_new_start() {
        restarts(
            edit("pub open: f32,", "pub open: f32, locked: bool,"),
            "Door",
        );
        restarts(
            edit("#[pulsar::class]", "#[pulsar::class(category = \"Doors\")]"),
            "Door",
        );
        restarts(
            edit("Self { open: 0.0", "Self { open: 1.0"),
            "a trait of Door",
        );
        restarts(
            edit("is_open(&self) -> bool", "is_open(&self, _by: f32) -> bool"),
            "is_open",
        );
        restarts(
            edit(
                "#[reflect_method]",
                "#[reflect_method]\npub fn shut(&self) {}\n#[reflect_method]",
            ),
            "shut",
        );
        restarts(edit("fn eased", "struct Key;\nfn eased"), "Key");
        restarts(edit("fn eased", "#[no_mangle]\nfn eased"), "eased");
        restarts(
            edit("            value\n", "struct Local(f32); Local(value).0"),
            "eased",
        );
    }

    #[test]
    fn a_value_the_crate_keeps_needs_a_new_start() {
        let kept = |item: &str| {
            let before = format!("{DOOR}\n{item}");
            let after = before.replace("SPEED * delta", "delta");
            compare(&sources(&before), &sources(&after))
        };
        restarts(
            kept("static OPENED: AtomicU32 = AtomicU32::new(0);"),
            "OPENED",
        );
        restarts(kept("static mut OPENED: u32 = 0;"), "OPENED");
        restarts(
            kept("thread_local! { static SEEN: Cell<u8> = Cell::new(0); }"),
            "thread_local!",
        );
        restarts(
            kept("fn id() -> u32 { static NEXT: AtomicU32 = AtomicU32::new(0); 0 }"),
            "NEXT",
        );
        assert_eq!(
            kept("static NAMES: [&str; 2] = [\"a\", \"b\"];"),
            Change::Code
        );
    }

    #[test]
    fn files_that_come_and_go_need_a_new_start_and_broken_ones_wait() {
        let mut more = sources(DOOR);
        more.insert("key.rs".into(), String::new());
        restarts(compare(&sources(DOOR), &more), "key.rs");
        restarts(compare(&more, &sources(DOOR)), "key.rs");
        assert_eq!(edit("fn eased(", "fn eased"), Change::Broken);
    }

    const PANEL: &str = r#"
        use gpui::*;

        const GAP: f32 = 4.0;
        const ROWS: usize = 4;
        pub static OPENED: AtomicUsize = AtomicUsize::new(0);

        pub struct Panel { title: String, rows: [f32; ROWS] }

        impl Render for Panel {
            fn render(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
                div().gap(GAP).on_click(|_| println!("a"))
            }
        }

        impl Panel {
            pub fn title(&self) -> &str { &self.title }
            fn count(&self) -> usize { static SEEN: AtomicUsize = AtomicUsize::new(1); 2 }
            #[inline]
            pub fn first(&self) -> f32 { self.rows[0] }
            async fn load(&self) { self.title.len(); }
        }

        fn shown<T: Debug>(value: T) -> String { format!("{value:?}") }
        const fn double(value: usize) -> usize { value * 2 }

        #[cfg(test)]
        mod tests { #[test] fn it_works() { assert!(true); } }
    "#;

    fn edit_program(from: &str, to: &str) -> ProgramChange {
        assert!(PANEL.contains(from), "{from}");
        compare_program(&sources(PANEL), &sources(&PANEL.replace(from, to)))
    }

    fn edited(from: &str, to: &str) -> EditedFunction {
        match edit_program(from, to) {
            ProgramChange::Code(edited) if edited.functions.len() == 1 => {
                edited.functions.into_iter().next().unwrap()
            }
            other => panic!("{other:?}, expected one function for {to}"),
        }
    }

    fn program_restarts(from: &str, to: &str, naming: &str) {
        match edit_program(from, to) {
            ProgramChange::Restart(why) => assert!(why.contains(naming), "{why}"),
            other => panic!("{other:?}, expected a restart for {naming}"),
        }
    }

    #[test]
    fn an_edit_of_the_program_names_the_functions_and_who_else_has_them() {
        let render = edited("\"a\"", "\"b\"");
        assert_eq!(
            (render.of.as_deref(), &*render.name),
            (Some("Panel"), "render")
        );
        // The type `impl IntoElement` stands for may be another one now.
        assert!(render.new_shape && render.public && !render.copied);

        let title = edited("&self.title }", "self.title.trim() }");
        assert!(!title.new_shape && title.public && !title.copied);
        // Private, so all its callers are compiled with it.
        let count = edited("fn count(&self)", "fn count(&self, more: bool)");
        assert!(count.new_shape && !count.public);
        assert!(edited("self.rows[0]", "self.rows[1]").copied);
        assert!(edited("{value:?}", "<{value:?}>").copied);
        assert!(edited("self.title.len()", "self.title.is_empty()").new_shape);
        assert_eq!(
            nameless_functions(&sources(PANEL)),
            BTreeSet::from([
                (Some("Panel".into()), "load".into()),
                (Some("Panel".into()), "render".into())
            ])
        );
    }

    #[test]
    fn a_program_keeps_its_statics_and_its_types() {
        // A game's patch would start `OPENED` over; the program's uses it.
        assert_eq!(
            edit_program("GAP: f32 = 4.0", "GAP: f32 = 5.0"),
            ProgramChange::Code(Edited {
                constant: true,
                ..Edited::default()
            })
        );
        program_restarts("ROWS: usize = 4", "ROWS: usize = 5", "ROWS");
        program_restarts("AtomicUsize::new(0)", "AtomicUsize::new(9)", "OPENED");
        program_restarts("AtomicUsize::new(1)", "AtomicUsize::new(9)", "count");
        program_restarts("title: String", "title: Rc<str>", "Panel");
        program_restarts("fn title(&self)", "fn title(&self, short: bool)", "title");
        program_restarts("value * 2", "value * 3", "double");
        program_restarts(
            "impl Render for Panel {",
            "impl Render for Panel { fn other(&self) {}",
            "Panel",
        );
    }

    #[test]
    fn an_edit_of_tests_and_comments_leaves_the_program_as_it_is() {
        let tests = edit_program("assert!(true)", "assert!(1 == 1)");
        assert_eq!(tests, ProgramChange::Code(Edited::default()));
        assert_eq!(
            edit_program("fn shown", "// Shown.\n        fn shown"),
            ProgramChange::Nothing
        );
        assert_eq!(edit_program("fn shown<", "fn shown"), ProgramChange::Broken);
        // A new function changes nothing by itself.
        assert_eq!(
            edit_program("fn shown", "fn new() {}\n        fn shown"),
            ProgramChange::Code(Edited::default())
        );
    }
}
