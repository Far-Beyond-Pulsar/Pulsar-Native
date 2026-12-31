//! Parts of a file: putting one in its place, taking one out, leaving large ones out of an
//! answer, and finding the fields that a file would lose.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The fewest characters a field of an abridged object may have.
const LEAST_ROOM: usize = 200;
/// The most fields of an abridged object that are listed.
const MOST_FIELDS: usize = 300;
/// How many items of a long list are shown at once, when they are large.
const PAGE: usize = 100;
/// How long [`lost_fields`] goes on trying out fields.
const TRY_FOR: Duration = Duration::from_secs(10);

fn escaped(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

/// Put `new` at the pointer `at` of `whole`.
pub(super) fn place(whole: &mut Value, at: &str, new: Value) -> Result<(), String> {
    let nowhere = || format!("The file has nothing at `{at}` that can be replaced.");
    let (parent, last) = at.rsplit_once('/').ok_or_else(nowhere)?;
    let last = last.replace("~1", "/").replace("~0", "~");
    match whole.pointer_mut(parent).ok_or_else(nowhere)? {
        Value::Object(fields) => {
            fields.insert(last, new);
        }
        Value::Array(items) if last == "-" => items.push(new),
        Value::Array(items) => {
            let index = last.parse::<usize>().ok();
            let item = index.and_then(|index| items.get_mut(index));
            *item.ok_or_else(nowhere)? = new;
        }
        _ => return Err(nowhere()),
    }
    Ok(())
}

/// Take what is at the pointer `at` out of `whole`.
pub(super) fn remove(whole: &mut Value, at: &str) -> Result<(), String> {
    let nowhere = || format!("The file has nothing at `{at}` that can be removed.");
    let (parent, last) = at.rsplit_once('/').ok_or_else(nowhere)?;
    let last = last.replace("~1", "/").replace("~0", "~");
    match whole.pointer_mut(parent).ok_or_else(nowhere)? {
        Value::Object(fields) => {
            fields.remove(&last).ok_or_else(nowhere)?;
        }
        Value::Array(items) => {
            let index = last.parse::<usize>().ok();
            let index = index.filter(|index| *index < items.len());
            items.remove(index.ok_or_else(nowhere)?);
        }
        _ => return Err(nowhere()),
    }
    Ok(())
}

/// Take out of `value` the fields that a check makes up anew each time, such as an
/// id. `again` is what it made of the same text another time.
pub(super) fn remove_made_up(value: &mut Value, again: &Value) {
    match (value, again) {
        (Value::Object(fields), Value::Object(again)) => {
            fields.retain(|name, field| match (&*field, again.get(name)) {
                (Value::Object(_), Some(Value::Object(_)))
                | (Value::Array(_), Some(Value::Array(_))) => true,
                (field, again) => Some(field) == again,
            });
            for (name, field) in fields {
                if let Some(again) = again.get(name) {
                    remove_made_up(field, again);
                }
            }
        }
        (Value::Array(items), Value::Array(again)) => {
            for (item, again) in items.iter_mut().zip(again) {
                remove_made_up(item, again);
            }
        }
        _ => {}
    }
}

/// Whether all that the file `held` has in it is the same in `now` as in `kept`,
/// which is `held` as this build saves it. What only the check put in `kept` can
/// be another in `now`.
pub(super) fn keeps_what_was_there(held: &Value, kept: &Value, now: &Value) -> bool {
    match (held, kept, now) {
        (Value::Object(held), Value::Object(kept), Value::Object(now)) => {
            held.iter().all(|(name, held)| match kept.get(name) {
                Some(kept) => now
                    .get(name)
                    .is_some_and(|now| keeps_what_was_there(held, kept, now)),
                None => true,
            })
        }
        (Value::Array(held), Value::Array(kept), Value::Array(now))
            if held.len() == kept.len() && kept.len() == now.len() =>
        {
            let kept_and_now = kept.iter().zip(now);
            held.iter()
                .zip(kept_and_now)
                .all(|(held, (kept, now))| keeps_what_was_there(held, kept, now))
        }
        _ => kept == now,
    }
}

/// Whether `value` holds nothing at all.
pub(super) fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

/// The text that stands for a part that was left out. [`is_abridged`] knows it.
fn marker(what: &str, size: usize, at: &str) -> Value {
    Value::String(format!("<{what}, {size} characters; at: \"{at}\">"))
}

/// `value` in about `room` characters: a part that does not fit is replaced by a
/// text that says what it is and where to read it.
fn abridge(value: &Value, at: &str, room: usize) -> Value {
    let size = value.to_string().len();
    if size <= room {
        return value.clone();
    }
    match value {
        Value::Object(fields) if fields.len() <= MOST_FIELDS => {
            let share = (room / fields.len().max(1)).max(LEAST_ROOM);
            let fields = fields.iter().map(|(name, field)| {
                let at = format!("{at}/{}", escaped(name));
                (name.clone(), abridge(field, &at, share))
            });
            Value::Object(fields.collect())
        }
        Value::Object(fields) => marker(&format!("an object of {} fields", fields.len()), size, at),
        Value::Array(items) => marker(&format!("a list of {} items", items.len()), size, at),
        _ => marker("a text", size, at),
    }
}

/// The part that a call asked for, in about `room` characters. A long list is
/// shown from its item `from` on, as far as there is room.
pub(super) fn show(value: &Value, at: &str, from: usize, room: usize) -> Result<Value, String> {
    let Value::Array(items) = value else {
        return match (from, value) {
            (0, Value::Object(_)) => Ok(abridge(value, at, room)),
            (0, _) => Ok(value.clone()),
            _ => Err(format!(
                "There is no list at `{at}`, so `from` has no meaning."
            )),
        };
    };
    if from > 0 && from >= items.len() {
        return Err(format!("The list at `{at}` has {} items.", items.len()));
    }
    if from == 0 && value.to_string().len() <= room {
        return Ok(value.clone());
    }
    let size = |items: &[Value]| -> usize { items.iter().map(|item| item.to_string().len()).sum() };
    let mut shown = Vec::new();
    if from > 0 {
        let what = format!("items 0 to {}", from - 1);
        shown.push(marker(&what, size(&items[..from]), at));
    }
    let share = (room / (items.len() - from).min(PAGE)).max(LEAST_ROOM);
    let mut used = 0;
    for (index, item) in items.iter().enumerate().skip(from) {
        if used >= room {
            let what = format!(
                "items {index} to {}: read on `from` {index}",
                items.len() - 1
            );
            shown.push(marker(&what, size(&items[index..]), at));
            break;
        }
        let item = abridge(item, &format!("{at}/{index}"), share);
        used += item.to_string().len();
        shown.push(item);
    }
    Ok(Value::Array(shown))
}

/// Whether `value` holds a text that [`marker`] put in place of a part.
pub(super) fn is_abridged(value: &Value) -> bool {
    match value {
        Value::String(text) => text.starts_with('<') && text.contains(" characters; at: \""),
        Value::Array(items) => items.iter().any(is_abridged),
        Value::Object(fields) => fields.values().any(is_abridged),
        _ => false,
    }
}

/// The fields at the top of `before` that `after` does not have.
pub(super) fn removed(before: &Value, after: &Value) -> Vec<String> {
    let (Value::Object(before), Value::Object(after)) = (before, after) else {
        return Vec::new();
    };
    let gone = before.keys().filter(|name| !after.contains_key(*name));
    gone.cloned().collect()
}

/// A list that has fewer items in what would be written.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Shorter {
    /// Where it is in what was given.
    pub at: String,
    pub from: usize,
    pub to: usize,
}

impl std::fmt::Display for Shorter {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "`{}` from {} to {} items", self.at, self.from, self.to)
    }
}

/// The lists of `given` that have fewer items in `kept`. Which items are gone
/// cannot be told, so what is in such a list is not compared.
pub(super) fn shortened(given: &Value, kept: &Value) -> Vec<Shorter> {
    fn walk(given: &Value, kept: &Value, at: &str, out: &mut Vec<Shorter>) {
        match (given, kept) {
            (Value::Object(given), Value::Object(kept)) => {
                for (name, given) in given {
                    if let Some(kept) = kept.get(name) {
                        walk(given, kept, &format!("{at}/{}", escaped(name)), out);
                    }
                }
            }
            (Value::Array(given), Value::Array(kept)) if kept.len() < given.len() => {
                out.push(Shorter {
                    at: at.to_owned(),
                    from: given.len(),
                    to: kept.len(),
                });
            }
            (Value::Array(given), Value::Array(kept)) => {
                for (n, (given, kept)) in given.iter().zip(kept).enumerate() {
                    walk(given, kept, &format!("{at}/{n}"), out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(given, kept, "", &mut out);
    out
}

/// Whether `list` became shorter because of a change elsewhere in the file: some
/// formats make a list from other parts, such as the wires of a pin from the
/// wires of the graph. The caller left it as it is in `held`, the file before the
/// call, and the check of that file keeps all of it (`held_kept`). So its items
/// were known, and they went with what the caller changed.
pub(super) fn follows(list: &Shorter, given: &Value, held: &Value, held_kept: &Value) -> bool {
    let Some(before) = counterpart(given, held, &list.at) else {
        return false;
    };
    let items = held.pointer(&before);
    items.is_some()
        && items == given.pointer(&list.at)
        && items
            .zip(held_kept.pointer(&before))
            .is_some_and(|(items, kept)| holds_all(items, kept))
}

/// Whether all of `value` is in `kept`, which can have more fields.
fn holds_all(value: &Value, kept: &Value) -> bool {
    match (value, kept) {
        (Value::Object(value), Value::Object(kept)) => value.iter().all(|(name, value)| {
            let kept = kept.get(name);
            kept.is_some_and(|kept| holds_all(value, kept))
        }),
        (Value::Array(value), Value::Array(kept)) => {
            value.len() == kept.len() && value.iter().zip(kept).all(|(a, b)| holds_all(a, b))
        }
        _ => value == kept,
    }
}

/// Where in `held` the part is that is at the pointer `at` of `given`: items move
/// up when one before them is removed.
fn counterpart(given: &Value, held: &Value, at: &str) -> Option<String> {
    let (mut given, mut held) = (given, held);
    let mut before = String::new();
    for part in at.split('/').skip(1) {
        let step = match (given, held) {
            (Value::Array(items), Value::Array(of_held)) => {
                partner(items, part.parse().ok()?, of_held)?.to_string()
            }
            _ => part.to_owned(),
        };
        given = given.pointer(&format!("/{part}"))?;
        held = held.pointer(&format!("/{step}"))?;
        before.push('/');
        before.push_str(&step);
    }
    Some(before)
}

/// The place in `held` of the item `index` of `items`: the one of its `id` or
/// `name`, and without those the one in its place, or like it if some were added
/// or removed.
fn partner(items: &[Value], index: usize, held: &[Value]) -> Option<usize> {
    let item = items.get(index)?;
    let name = ["id", "name"]
        .into_iter()
        .find_map(|field| Some((field, item.get(field)?)));
    match name {
        Some((field, name)) => {
            let mut same = held
                .iter()
                .enumerate()
                .filter(|(_, held)| held.get(field) == Some(name));
            let (place, _) = same.next()?;
            // Of two with one name, it could be either.
            same.next().is_none().then_some(place)
        }
        None if items.len() == held.len() => Some(index),
        None => held.iter().position(|held| held == item),
    }
}

/// The numbers of `given` that are `null` in `kept`: they are too large for the
/// type that holds them, and JSON has no word for infinity.
pub(super) fn too_large(given: &Value, kept: &Value) -> Vec<String> {
    fn walk(given: &Value, kept: &Value, at: &str, out: &mut Vec<String>) {
        match (given, kept) {
            (Value::Number(_), Value::Null) => out.push(at.to_owned()),
            (Value::Object(given), Value::Object(kept)) => {
                for (name, given) in given {
                    if let Some(kept) = kept.get(name) {
                        walk(given, kept, &format!("{at}/{}", escaped(name)), out);
                    }
                }
            }
            (Value::Array(given), Value::Array(kept)) if given.len() == kept.len() => {
                for (n, (given, kept)) in given.iter().zip(kept).enumerate() {
                    walk(given, kept, &format!("{at}/{n}"), out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(given, kept, "", &mut out);
    out
}

/// Whether a check gave `held` for one text and `now` for another, but for what
/// it makes up anew each time, such as an id: that differs in `again`, which it
/// gave for the same text as `now`.
pub(super) fn is_same_but_made_up(held: &Value, now: &Value, again: &Value) -> bool {
    match (held, now, again) {
        (Value::Object(held), Value::Object(now), Value::Object(again)) => {
            held.len() == now.len()
                && held.iter().all(|(name, held)| {
                    let now = now.get(name).zip(again.get(name));
                    now.is_some_and(|(now, again)| is_same_but_made_up(held, now, again))
                })
        }
        (Value::Array(held), Value::Array(now), Value::Array(again)) => {
            held.len() == now.len()
                && now.len() == again.len()
                && held
                    .iter()
                    .zip(now.iter().zip(again))
                    .all(|(held, (now, again))| is_same_but_made_up(held, now, again))
        }
        _ => held == now || now != again,
    }
}

/// The fields of `given` that are not in `kept`, but for what is in a list that is
/// [`shortened`].
fn missing(given: &Value, kept: &Value, at: &str, out: &mut Vec<String>) {
    match (given, kept) {
        (Value::Object(given), Value::Object(kept)) => {
            for (name, value) in given {
                let at = format!("{at}/{}", escaped(name));
                match kept.get(name) {
                    Some(kept) => missing(value, kept, &at, out),
                    None => out.push(at),
                }
            }
        }
        (Value::Array(given), Value::Array(kept)) if given.len() <= kept.len() => {
            for (n, (given, kept)) in given.iter().zip(kept).enumerate() {
                missing(given, kept, &format!("{at}/{n}"), out);
            }
        }
        _ => {}
    }
}

/// Give `given` the fields that only `kept` has.
fn fill(given: &mut Value, kept: &Value) {
    match (given, kept) {
        (Value::Object(given), Value::Object(kept)) => {
            for (name, kept) in kept {
                match given.get_mut(name) {
                    Some(given) => fill(given, kept),
                    None => {
                        given.insert(name.clone(), kept.clone());
                    }
                }
            }
        }
        (Value::Array(given), Value::Array(kept)) if given.len() == kept.len() => {
            for (given, kept) in given.iter_mut().zip(kept) {
                fill(given, kept);
            }
        }
        _ => {}
    }
}

/// The lists in `value`, which is at the pointer `at`, that are not empty, with
/// their length; not those inside of one.
fn lists(value: &Value, at: &str, out: &mut Vec<(String, usize)>) {
    match value {
        Value::Array(items) if !items.is_empty() => out.push((at.to_owned(), items.len())),
        Value::Object(fields) => {
            for (name, field) in fields {
                lists(field, &format!("{at}/{}", escaped(name)), out);
            }
        }
        _ => {}
    }
}

/// `at` with a star for each place in a list.
fn starred(at: &str) -> String {
    let place = at.split('/').map(|part| match part.parse::<usize>() {
        Ok(_) => "*",
        Err(_) => part,
    });
    place.collect::<Vec<_>>().join("/")
}

/// The lists at the pointers `gone` that are read, and whose items are, as far as
/// one check for each [`starred`] place tells: a recording has a list of keys for
/// each bone, and a check for each takes long. All lists of one place are emptied
/// at once. They are in items of their own, so each list whose item comes out
/// another way than in `outcome` made that difference. The others are not told of.
fn read_lists(
    gone: &[String],
    base: &Value,
    outcome: &Value,
    check: impl Fn(&Value) -> Option<Value>,
) -> HashSet<String> {
    let mut alike: HashMap<String, Vec<&String>> = HashMap::new();
    for at in gone {
        let items = base.pointer(at).and_then(Value::as_array);
        if items.is_some_and(|items| !items.is_empty()) {
            alike.entry(starred(at)).or_default().push(at);
        }
    }
    let mut read = HashSet::new();
    for lists in alike.into_values().filter(|lists| lists.len() > 1) {
        let mut trial = base.clone();
        for at in &lists {
            if let Some(list) = trial.pointer_mut(at) {
                *list = json!([]);
            }
        }
        let Some(emptied) = check(&trial) else {
            continue;
        };
        let differs = |at: &&String| {
            let holder = at.rsplit_once('/').map_or("", |(up, _)| up);
            let before = outcome.pointer(holder).zip(emptied.pointer(holder));
            before.is_some_and(|(before, now)| before != now)
        };
        read.extend(lists.into_iter().filter(differs).cloned());
    }
    read
}

/// Fields alike in this are read by the same code: where they are, whatever their
/// place in a list, and what is beside them and beside what holds them, up to the
/// top. Any text there can name a variant, whatever its field is called, so all
/// of them count, and so do the names and types of the other fields.
fn kind_of(whole: &Value, at: &str) -> (String, u64) {
    let mut hasher = DefaultHasher::new();
    let mut inside = at;
    while let Some((up, _)) = inside.rsplit_once('/') {
        inside = up;
        let Some(Value::Object(fields)) = whole.pointer(up) else {
            continue;
        };
        fields.len().hash(&mut hasher);
        for (name, field) in fields {
            name.hash(&mut hasher);
            std::mem::discriminant(field).hash(&mut hasher);
            field.as_str().hash(&mut hasher);
        }
    }
    (starred(at), hasher.finish())
}

/// What a file would lose.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Lost {
    /// The fields that this build does not know.
    pub fields: Vec<String>,
    /// The lists that are left out though they have items, as [`shortened`] tells
    /// of others.
    pub lists: Vec<Shorter>,
}

/// What of `given` the file would lose, but for the lists that are [`shortened`].
/// `kept` is what would be written.
///
/// A field that `kept` lacks may also be known: one that holds its default is
/// often left out, and an old name is read and written as the new one. `check`
/// tells them apart. It reads a file and returns what would be written; when a
/// field can hold nonsense and the outcome is the same, nothing reads it. When it
/// is read, but a list in it can be empty and the outcome is the same, the items
/// of that list were dropped: a list that is left out for holding its default
/// says something else when it is empty.
pub(super) fn lost_fields(
    given: &Value,
    kept: &Value,
    check: impl Fn(&Value) -> Option<Value>,
) -> Result<Lost, String> {
    lost_within(TRY_FOR, given, kept, check)
}

pub(super) fn lost_within(
    limit: Duration,
    given: &Value,
    kept: &Value,
    check: impl Fn(&Value) -> Option<Value>,
) -> Result<Lost, String> {
    let mut lost = Lost::default();
    let mut gone = Vec::new();
    missing(given, kept, "", &mut gone);
    if gone.is_empty() {
        return Ok(lost);
    }
    let deadline = Instant::now() + limit;
    // With what the check made up, such as a fresh id, so that it makes up nothing
    // else the next time.
    let mut base = given.clone();
    fill(&mut base, kept);
    let (base, outcome) = match check(&base) {
        Some(outcome) => (base, outcome),
        None => (given.clone(), kept.clone()),
    };
    // Whether the outcome is the same with `value` at the pointer `at`.
    let makes_no_difference = |at: &str, value: Value| {
        if Instant::now() >= deadline {
            return Err(
                "Too many fields of the file would not be written back to try out each. Leave \
                 out those that hold their default, or write it in parts with `at`."
                    .to_owned(),
            );
        }
        let mut trial = base.clone();
        if let Some(field) = trial.pointer_mut(at) {
            *field = value;
        }
        Ok(check(&trial).as_ref() == Some(&outcome))
    };
    let read = read_lists(&gone, &base, &outcome, &check);
    let nonsense = json!({ "\u{1}not a value of any field": [null] });
    let mut tried: HashMap<(String, u64), bool> = HashMap::new();
    for at in gone.into_iter().filter(|at| !read.contains(at)) {
        let kind = kind_of(given, &at);
        let is_unread = match tried.get(&kind) {
            Some(is_unread) => *is_unread,
            None => {
                let is_unread = makes_no_difference(&at, nonsense.clone())?;
                tried.insert(kind, is_unread);
                is_unread
            }
        };
        if is_unread {
            lost.fields.push(at);
            continue;
        }
        let mut inside = Vec::new();
        if let Some(field) = given.pointer(&at) {
            lists(field, &at, &mut inside);
        }
        for (at, items) in inside {
            if makes_no_difference(&at, json!([]))? {
                lost.lists.push(Shorter {
                    at,
                    from: items,
                    to: 0,
                });
            }
        }
    }
    Ok(lost)
}
