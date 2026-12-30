//! The rows the Hierarchy panel shows, kept from one render to the next.
//!
//! Only the objects that can be scrolled to (the roots and what is in an
//! expanded object) have a row, and a change reads again the rows of the
//! objects it touched. So an edit costs what it changed, and opening a level
//! of many objects costs what is expanded.
//!
//! [`HierarchyWatch`](crate::scene_edit::objects::HierarchyWatch) says what
//! changed. A change to a list of children walks the expanded tree again,
//! which reads no row it already has. Everything is read again only when a
//! change journal lost entries or the world was replaced.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use engine_backend::scene::level_instances::{self, InternalPart};
use engine_backend::scene::{SceneWorldExt, Selected, SiblingIndex, StableId};
use helio_component::components::ObjectMovability;
use pulsar_scene_model::holders::holders;
use pulsar_scenedb::{Entity, World};

use super::{remote_colors, ClassRole};
use crate::extend::ObjectIconRegistration;
use crate::scene_edit::objects::{hierarchy_row, HierarchyChanges, HierarchyObjectProjection};
use crate::scene_edit::split_files::{closed_objects, ClosedObject};

/// What the other participants of a shared session have selected.
pub(super) type RemoteSelection = Vec<(u32, Vec<collab::ObjectId>)>;

/// What one row shows.
pub(super) struct Row {
    pub object: HierarchyObjectProjection,
    pub is_selected: bool,
    pub class_role: ClassRole,
    /// The object's authored movability (from
    /// `helio_component::components::object_movability`); `None` for objects
    /// with no mesh or light.
    pub movability: Option<ObjectMovability>,
    /// Colors of the other participants who have this object selected (a
    /// shared session).
    pub others: Vec<u32>,
}

/// A row, shared with the tree that draws it: an edit is seen by the next
/// draw without a new list of rows.
pub(super) type SharedRow = Rc<RefCell<Row>>;

/// An object in the tree.
#[derive(Clone)]
enum Node {
    Open(Entity),
    /// In a region that is not open: only its file has it.
    Closed(String),
}

struct OpenRow {
    row: SharedRow,
    children: Vec<Entity>,
}

/// The objects in closed regions.
#[derive(Default)]
struct Closed {
    objects: BTreeMap<String, ClosedObject>,
    /// Ordered children by parent.
    children: HashMap<String, Vec<String>>,
    /// Those with no closed parent, in order.
    top: Vec<String>,
    rows: HashMap<String, SharedRow>,
}

impl Closed {
    fn read(world: &World) -> Self {
        let objects = closed_objects(world);
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        let mut top = Vec::new();
        for (id, object) in &objects {
            match object
                .parent
                .as_ref()
                .filter(|it| objects.contains_key(*it))
            {
                Some(parent) => children.entry(parent.clone()).or_default().push(id.clone()),
                None => top.push(id.clone()),
            }
        }
        let place = |id: &String| objects.get(id).map_or(0, |object| object.place);
        top.sort_by_key(place);
        for siblings in children.values_mut() {
            siblings.sort_by_key(place);
        }
        Self {
            objects,
            children,
            top,
            rows: HashMap::new(),
        }
    }

    fn row(&mut self, id: &str, remote: &RemoteSelection) -> Option<SharedRow> {
        if let Some(row) = self.rows.get(id) {
            return Some(row.clone());
        }
        let object = self.objects.get(id)?;
        let row = Rc::new(RefCell::new(Row {
            object: HierarchyObjectProjection {
                id: id.to_string(),
                name: object.name.clone(),
                object_type: object.object_type,
                visible: true,
                hidden_by_parent: false,
                children: self.children.get(id).cloned().unwrap_or_default(),
                icon_asset: None,
                kind_icon: None,
            },
            is_selected: false,
            class_role: ClassRole::Closed,
            movability: None,
            others: remote_colors(remote, id),
        }));
        self.rows.insert(id.to_string(), row.clone());
        Some(row)
    }

    /// The level's roots, each closed one where it is among the `open` ones,
    /// which keep their order.
    fn among(&self, world: &World, open: Vec<Entity>) -> Vec<Node> {
        let place = |id: &String| self.objects.get(id).map_or(0, |object| object.place);
        let mut top = self.top.iter().peekable();
        let mut roots = Vec::with_capacity(open.len() + self.top.len());
        for root in open {
            let index = world.get::<SiblingIndex>(root).map(|index| index.0);
            if let Some(index) = index.filter(|_| top.peek().is_some()) {
                while let Some(id) = top.next_if(|id| place(id) < index) {
                    roots.push(Node::Closed(id.clone()));
                }
            }
            roots.push(Node::Open(root));
        }
        roots.extend(top.cloned().map(Node::Closed));
        roots
    }
}

/// See the module doc.
#[derive(Default)]
pub(super) struct HierarchyRows {
    open: HashMap<Entity, OpenRow>,
    /// The row that lists each object as a child.
    listed_in: HashMap<Entity, Entity>,
    /// Rows that list a child another row was since read to have.
    outdated: HashSet<Entity>,
    closed: Closed,
    selected: HashSet<Entity>,
    remote: RemoteSelection,
    /// The rows in the order they are shown.
    pub shown: Arc<[SharedRow]>,
    pub roots: Arc<[String]>,
    /// How many objects the level has, shown or not.
    pub count: usize,
    /// How many rows were read since it was made.
    #[cfg(test)]
    reads: usize,
}

impl HierarchyRows {
    /// Take in `changes`; `expanded` says which objects are. Whether
    /// [`shown`](Self::shown) or a list of children is another than before.
    pub fn update(
        &mut self,
        world: &World,
        changes: &HierarchyChanges,
        remote: RemoteSelection,
        expanded: &dyn Fn(&str) -> bool,
    ) -> bool {
        if changes.selection || changes.all {
            self.select(holders::<Selected>(world).into_iter().collect());
        }
        if remote != self.remote {
            self.remote = remote;
            for (row, _) in self.all_rows() {
                let mut row = row.borrow_mut();
                row.others = remote_colors(&self.remote, &row.object.id);
            }
        }
        if changes.all {
            self.open.clear();
            self.listed_in.clear();
            self.outdated.clear();
        }
        if changes.all || changes.regions {
            self.closed = Closed::read(world);
        }
        let icons = crate::extend::object_icon_registrations();
        if changes.fields {
            // A component's own values, which no journal here follows.
            for (row, entity) in self.all_rows() {
                let Some(entity) = entity else { continue };
                let mut row = row.borrow_mut();
                row.movability = helio_component::components::object_movability(world, entity);
                row.object.kind_icon = crate::extend::object_icon_with(&icons, world, entity);
            }
        }
        for entity in self.stale(world, changes) {
            if !self.open.contains_key(&entity) {
                continue;
            }
            // One that is gone, or is no object now, is not walked to again.
            if world.get::<StableId>(entity).is_some() {
                self.read(world, entity, &icons);
            }
        }
        let relisted = changes.all || changes.regions || !changes.lists.is_empty();
        if relisted {
            let objects = world.query::<&StableId>().count();
            let parts = world.query::<&InternalPart>().count();
            self.count = objects.saturating_sub(parts) + self.closed.objects.len();
            self.walk(world, expanded);
        }
        relisted
    }

    /// The rows whose object is in `changes`, or shows something of one that
    /// is: what is under it, and the row that lists or listed it as a child.
    fn stale(&self, world: &World, changes: &HierarchyChanges) -> HashSet<Entity> {
        let mut stale = &changes.own | &self.outdated;
        for entity in &changes.lists {
            stale.extend(world.parent_of(*entity));
            stale.extend(self.listed_in.get(entity));
        }
        let mut below: Vec<Entity> = changes.below.iter().copied().collect();
        let mut seen = HashSet::new();
        while let Some(entity) = below.pop() {
            if seen.insert(entity) {
                if let Some(row) = self.open.get(&entity) {
                    below.extend(&row.children);
                }
            }
        }
        stale.extend(seen);
        stale
    }

    /// Every row there is, with the entity of an open object.
    fn all_rows(&self) -> impl Iterator<Item = (&SharedRow, Option<Entity>)> {
        let open = self
            .open
            .iter()
            .map(|(entity, it)| (&it.row, Some(*entity)));
        open.chain(self.closed.rows.values().map(|row| (row, None)))
    }

    /// Flip the flags of the rows whose object joined or left the selection.
    fn select(&mut self, selected: HashSet<Entity>) {
        for entity in self.selected.symmetric_difference(&selected) {
            if let Some(it) = self.open.get(entity) {
                it.row.borrow_mut().is_selected = selected.contains(entity);
            }
        }
        self.selected = selected;
    }

    /// Read `entity`'s row, in place if there is one.
    fn read(&mut self, world: &World, entity: Entity, icons: &[&'static ObjectIconRegistration]) {
        #[cfg(test)]
        {
            self.reads += 1;
        }
        let children = world.children_of(Some(entity));
        let object = hierarchy_row(world, entity, &children, icons);
        let class_role = if pulsar_class::world::is_class_root(world, entity) {
            ClassRole::Root
        } else if pulsar_class::world::is_generated_child(world, entity) {
            ClassRole::Owned
        } else if level_instances::is_member(world, entity) {
            ClassRole::Instanced
        } else {
            ClassRole::None
        };
        let row = Row {
            is_selected: self.selected.contains(&entity),
            class_role,
            movability: helio_component::components::object_movability(world, entity),
            others: remote_colors(&self.remote, &object.id),
            object,
        };
        self.forget_children(entity);
        self.outdated.remove(&entity);
        for child in &children {
            let before = self.listed_in.insert(*child, entity);
            self.outdated.extend(before.filter(|it| *it != entity));
        }
        match self.open.get_mut(&entity) {
            Some(before) => {
                *before.row.borrow_mut() = row;
                before.children = children;
            }
            None => {
                let row = Rc::new(RefCell::new(row));
                self.open.insert(entity, OpenRow { row, children });
            }
        }
    }

    fn forget_children(&mut self, entity: Entity) {
        for child in self.open.get(&entity).iter().flat_map(|it| &it.children) {
            if self.listed_in.get(child) == Some(&entity) {
                self.listed_in.remove(child);
            }
        }
    }

    /// List the rows to show, from the roots down through what `expanded`
    /// names. Reads the rows it does not have and drops those not shown.
    pub fn walk(&mut self, world: &World, expanded: &dyn Fn(&str) -> bool) {
        let _scope = gpui::render_stats::scope("hierarchy: walk");
        let icons = crate::extend::object_icon_registrations();
        let mut next = self.closed.among(world, world.children_of(None));
        // A component's generated parts are their owner, not rows of their own.
        let is_part = |entity| world.get::<InternalPart>(entity).is_some();
        next.retain(|node| !matches!(node, Node::Open(entity) if is_part(*entity)));
        let roots = next.iter().filter_map(|node| match node {
            Node::Open(entity) => world.stable_id_of(*entity).map(str::to_string),
            Node::Closed(id) => Some(id.clone()),
        });
        self.roots = roots.collect();
        next.reverse();

        let mut shown = Vec::with_capacity(self.shown.len());
        let mut walked = HashSet::with_capacity(self.open.len());
        while let Some(node) = next.pop() {
            match node {
                Node::Open(entity) => {
                    if is_part(entity) || !walked.insert(entity) {
                        continue;
                    }
                    if !self.open.contains_key(&entity) {
                        self.read(world, entity, &icons);
                    }
                    let Some(it) = self.open.get(&entity) else {
                        continue;
                    };
                    if expanded(&it.row.borrow().object.id) {
                        next.extend(it.children.iter().rev().copied().map(Node::Open));
                    }
                    shown.push(it.row.clone());
                }
                Node::Closed(id) => {
                    let Some(row) = self.closed.row(&id, &self.remote) else {
                        continue;
                    };
                    if expanded(&id) {
                        let children = row.borrow().object.children.clone();
                        next.extend(children.into_iter().rev().map(Node::Closed));
                    }
                    shown.push(row);
                }
            }
        }
        if walked.len() < self.open.len() {
            let gone = self.open.keys().filter(|it| !walked.contains(it));
            for entity in gone.copied().collect::<Vec<_>>() {
                self.forget_children(entity);
                self.outdated.remove(&entity);
                self.open.remove(&entity);
            }
        }
        self.shown = shown.into();
    }
}

/// The whole tree as the panel lists it with everything expanded: the roots,
/// and each object's children.
#[cfg(test)]
pub(crate) fn listed(world: &World) -> (Vec<String>, BTreeMap<String, Vec<String>>) {
    let mut rows = HierarchyRows::default();
    rows.update(world, &HierarchyChanges::everything(), Vec::new(), &|_| {
        true
    });
    let children = rows.shown.iter().map(|row| {
        let row = row.borrow();
        (row.object.id.clone(), row.object.children.clone())
    });
    (rows.roots.to_vec(), children.collect())
}

#[cfg(test)]
#[path = "rows_tests.rs"]
mod tests;
