//! What an edit of the game's source changes, and whether a running game can
//! take it.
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

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use engine_fs::{virtual_fs, FsMetadata};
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

/// Read the Rust files below `folder`.
pub fn read(folder: &Path) -> anyhow::Result<Sources> {
    let mut sources = Sources::new();
    for (path, _) in rust_files(folder)? {
        let name = path.strip_prefix(folder).unwrap_or(&path).to_owned();
        sources.insert(name, virtual_fs::read_to_string(&path)?);
    }
    Ok(sources)
}

/// The Rust files below `folder`, and what the file system says about each.
pub(crate) fn rust_files(folder: &Path) -> anyhow::Result<Vec<(PathBuf, FsMetadata)>> {
    let mut files = Vec::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in virtual_fs::list_dir(&folder)? {
            let path = folder.join(entry.name);
            if entry.is_dir {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let about = virtual_fs::metadata(&path)?;
                files.push((path, about));
            }
        }
    }
    Ok(files)
}

/// Compare the sources the running game was built from, patches included, with
/// what they are `now`.
pub fn compare(running: &Sources, now: &Sources) -> Change {
    if running == now {
        return Change::Nothing;
    }
    for path in now.keys() {
        if !running.contains_key(path) {
            return Change::Restart(format!("{} is a new file", path.display()));
        }
    }
    for path in running.keys() {
        if !now.contains_key(path) {
            return Change::Restart(format!("{} is gone", path.display()));
        }
    }
    let (Some(before), Some(after)) = (outlines(running), outlines(now)) else {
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
    let depended_on: BTreeSet<&String> =
        after.values().flat_map(|outline| &outline.words).collect();
    for (path, after) in &after {
        for (name, value) in &after.constants {
            let same = before[path].constants.get(name) == Some(value);
            if same {
                continue;
            }
            if depended_on.contains(name) {
                return Change::Restart(format!(
                    "the constant {name} in {} changed, and a type may depend on it",
                    path.display()
                ));
            }
            changed = true;
        }
        changed |= before[path].constants.len() != after.constants.len();
    }
    if changed {
        Change::Code
    } else {
        Change::Nothing
    }
}

fn outlines(sources: &Sources) -> Option<BTreeMap<&PathBuf, Outline>> {
    sources
        .iter()
        .map(|(path, text)| Some((path, Outline::of(&syn::parse_file(text).ok()?))))
        .collect()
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
}

impl Outline {
    fn of(file: &syn::File) -> Self {
        let mut outline = Self::default();
        let mut kept = Kept(None);
        kept.visit_file(file);
        outline.keeps = kept.0;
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
                Item::Use(item) => self.free(item),
                Item::Const(item) => self.constant(&item.ident, item),
                Item::Fn(item) => {
                    self.function(&item.sig, &item.attrs, &item.block, item);
                }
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
}
