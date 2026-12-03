//! Data models behind lists, trees and Markdown views.
//!
//! Plugins keep their bulk data here rather than in element trees, and change
//! it with small keyed operations: a git status refresh that changes three
//! files sends three updates, not the whole list. Trees load children lazily,
//! the first time a node is expanded. The GUI only draws the rows on screen,
//! from [`TreeModel::rows`].

use std::collections::{HashMap, HashSet};

use rmpv::Value;

use crate::protocol::{Span, decode_spans, get};

/// One row of a list or tree.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Item {
    /// Unique within the model; events name items by it.
    pub key: String,
    pub text: Vec<Span>,
    pub icon: Option<String>,
    pub icon_hl: Option<String>,
    /// Quieter text after the main text (a folder, a date).
    pub desc: Vec<Span>,
    /// A short label at the right edge (a status letter, a count).
    pub badge: Vec<Span>,
    pub tooltip: Option<String>,
    /// For trees: whether expanding it can show children. Children are asked
    /// for the first time it's expanded unless given up front.
    pub has_children: bool,
    /// For trees: start expanded. Only read when the key first appears;
    /// after that the user's choice (or [`Change::Expand`]) decides.
    pub expanded: bool,
    /// Children given up front, for small trees.
    pub children: Option<Vec<Item>>,
    /// Being worked on: a spinner shows in place of the icon.
    pub busy: bool,
    /// The ids of the list's `row_actions` that apply to this item, or
    /// `None` for all of them.
    pub actions: Option<Vec<String>>,
    /// Its text is set in the editor's font (code, keys); `desc` isn't.
    pub mono: bool,
    /// Its text wraps onto more lines instead of being cut off, so the row
    /// can be taller than the others.
    pub wrap: bool,
    /// A table's row: the text of each column, by the column's key.
    pub cells: HashMap<String, Vec<Span>>,
}

fn key_of(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => s.as_str().map(str::to_string),
        Value::Integer(i) => Some(i.to_string()),
        _ => None,
    }
}

impl Item {
    pub fn decode(v: &Value) -> Option<Item> {
        let key = get(v, "key").and_then(key_of)?;
        let str_field = |k| get(v, k).and_then(Value::as_str).map(str::to_string);
        let children = match get(v, "children") {
            Some(Value::Array(c)) => Some(c.iter().filter_map(Item::decode).collect::<Vec<_>>()),
            _ => None,
        };
        Some(Item {
            key,
            text: decode_spans(get(v, "text")),
            icon: str_field("icon"),
            icon_hl: str_field("icon_hl"),
            desc: decode_spans(get(v, "desc")),
            badge: decode_spans(get(v, "badge")),
            tooltip: str_field("tooltip"),
            has_children: get(v, "has_children")
                .and_then(Value::as_bool)
                .unwrap_or(children.as_ref().is_some_and(|c| !c.is_empty())),
            expanded: get(v, "expanded").and_then(Value::as_bool).unwrap_or(false),
            children,
            busy: get(v, "busy").and_then(Value::as_bool).unwrap_or(false),
            actions: match get(v, "actions") {
                Some(Value::Array(a)) => Some(a.iter().filter_map(key_of).collect()),
                _ => None,
            },
            mono: get(v, "mono").and_then(Value::as_bool).unwrap_or(false),
            wrap: get(v, "wrap").and_then(Value::as_bool).unwrap_or(false),
            cells: match get(v, "cells") {
                Some(Value::Map(cells)) => cells
                    .iter()
                    .filter_map(|(k, v)| Some((key_of(k)?, decode_spans(Some(v)))))
                    .collect(),
                _ => HashMap::new(),
            },
        })
    }
}

impl Item {
    /// Whether rows drawn from the two items take the same room: the same
    /// text, columns, badge, icon and so on. What only changes a row's look
    /// (its icon's colour, its tooltip) or a tree's state (`expanded`,
    /// `children`) doesn't count.
    pub fn same_layout(&self, other: &Item) -> bool {
        // Spelled out, so a new field has to be put on one side or the other.
        let Item {
            key,
            text,
            icon,
            icon_hl: _,
            desc,
            badge,
            tooltip: _,
            has_children,
            expanded: _,
            children: _,
            busy,
            actions,
            mono,
            wrap,
            cells,
        } = self;
        *key == other.key
            && *text == other.text
            && *icon == other.icon
            && *desc == other.desc
            && *badge == other.badge
            && *has_children == other.has_children
            && *busy == other.busy
            && *actions == other.actions
            && *mono == other.mono
            && *wrap == other.wrap
            && *cells == other.cells
    }
}

fn decode_items(v: Option<&Value>) -> Vec<Item> {
    match v {
        Some(Value::Array(items)) => items.iter().filter_map(Item::decode).collect(),
        _ => Vec::new(),
    }
}

/// One change to a model.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// Replace the top-level items.
    Set(Vec<Item>),
    /// Remove `delete` items at `at` under `parent` (top level if `None`) and
    /// insert `items` there.
    Splice {
        parent: Option<String>,
        at: usize,
        delete: usize,
        items: Vec<Item>,
    },
    /// Replace an item's content (by key), keeping its children and state.
    Update(Box<Item>),
    Remove(String),
    /// Set a node's children, e.g. after loading them.
    Children {
        parent: String,
        items: Vec<Item>,
    },
    /// Drop a node's loaded children, so they load again: now if it's
    /// open, else the next time it's opened.
    Unload(String),
    /// Expand or collapse a node.
    Expand {
        key: String,
        expanded: bool,
    },
    /// Select (and scroll to) an item. If it isn't in the tree yet, `path`
    /// (its ancestors, top down) is expanded, loading each as needed, and
    /// the item is revealed when it arrives.
    Reveal {
        key: String,
        path: Vec<String>,
    },
    /// Mark an item as the current one (the symbol under the cursor, the
    /// paused frame), or none. Unlike a reveal it leaves the selection
    /// alone. Its parents are opened, and with `scroll` the view scrolls
    /// to it.
    Current {
        key: Option<String>,
        scroll: bool,
    },
    /// Text models: replace or add to the text.
    SetText(String),
    Append(String),
    /// Log models: add output, drop it all, or keep only so many lines.
    LogAppend(String),
    LogClear,
    LogMaxLines(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelOp {
    pub model: u64,
    pub changes: Vec<Change>,
    /// The model was dropped in Lua.
    pub drop: bool,
}

impl ModelOp {
    pub fn decode(v: &Value) -> Option<ModelOp> {
        let model = get(v, "id").and_then(Value::as_u64)?;
        let drop = get(v, "drop").and_then(Value::as_bool).unwrap_or(false);
        let changes = match get(v, "changes") {
            Some(Value::Array(cs)) => cs.iter().filter_map(decode_change).collect(),
            _ => Vec::new(),
        };
        Some(ModelOp {
            model,
            changes,
            drop,
        })
    }
}

fn decode_change(v: &Value) -> Option<Change> {
    let k = get(v, "k")?.as_str()?;
    let key = || get(v, "key").and_then(key_of);
    Some(match k {
        "set" => Change::Set(decode_items(get(v, "items"))),
        "splice" => Change::Splice {
            parent: get(v, "parent").and_then(key_of),
            at: get(v, "at").and_then(Value::as_u64).unwrap_or(0) as usize,
            delete: get(v, "delete").and_then(Value::as_u64).unwrap_or(0) as usize,
            items: decode_items(get(v, "items")),
        },
        "update" => Change::Update(Box::new(Item::decode(get(v, "item")?)?)),
        "remove" => Change::Remove(key()?),
        "unload" => Change::Unload(key()?),
        "children" => Change::Children {
            parent: get(v, "parent").and_then(key_of)?,
            items: decode_items(get(v, "items")),
        },
        "expand" => Change::Expand {
            key: key()?,
            expanded: get(v, "expanded").and_then(Value::as_bool).unwrap_or(true),
        },
        "reveal" => Change::Reveal {
            key: key()?,
            path: match get(v, "path") {
                Some(Value::Array(p)) => p.iter().filter_map(key_of).collect(),
                _ => Vec::new(),
            },
        },
        "current" => Change::Current {
            key: key(),
            scroll: get(v, "scroll").and_then(Value::as_bool).unwrap_or(false),
        },
        "set_text" => Change::SetText(get(v, "text")?.as_str()?.to_string()),
        "append" => Change::Append(get(v, "text")?.as_str()?.to_string()),
        // Program output: bytes that aren't UTF-8 (Latin-1, say) show as
        // replacement characters rather than losing the whole append.
        "log" => {
            Change::LogAppend(String::from_utf8_lossy(get(v, "text")?.as_slice()?).into_owned())
        }
        "log_clear" => Change::LogClear,
        // A malformed limit is ignored rather than read as 0 (no limit).
        "log_max" => {
            let max = get(v, "max")?;
            let max = max
                .as_u64()
                .or_else(|| max.as_f64().filter(|f| *f >= 0.).map(|f| f as u64))?;
            Change::LogMaxLines(max as usize)
        }
        _ => return None,
    })
}

/// `item`, given again, with the state its node had before (in `old`, nodes
/// taken out of the tree): the user's expansion, whatever the item says,
/// and the children loaded under it unless it brings its own. Children it
/// brings keep their state the same way (see [`TreeModel::insert`]).
fn keep_state(old: &HashMap<String, Node>, mut item: Item) -> Item {
    if let Some(o) = old.get(&item.key) {
        let can_expand = item.has_children || item.children.as_ref().is_some_and(|c| !c.is_empty());
        item.expanded = o.expanded && can_expand;
        if item.children.is_none() && item.has_children {
            item.children = rebuild_children(old, o);
        }
    }
    item
}

/// The loaded children of `node` (taken out of a tree into `nodes`) as
/// items, with their own children and state, or `None` if they never loaded.
fn rebuild_children(nodes: &HashMap<String, Node>, node: &Node) -> Option<Vec<Item>> {
    let children = node.children.as_ref()?;
    Some(
        children
            .iter()
            .filter_map(|c| nodes.get(c))
            .map(|n| Item {
                expanded: n.expanded,
                children: rebuild_children(nodes, n),
                ..n.item.clone()
            })
            .collect(),
    )
}

#[derive(Debug, Clone)]
struct Node {
    item: Item,
    parent: Option<String>,
    /// `None` until loaded.
    children: Option<Vec<String>>,
    expanded: bool,
    /// Children were asked for and haven't arrived.
    loading: bool,
    /// The [`TreeModel::layout_version`] its item last changed size at.
    stamp: u64,
}

impl Node {
    /// Whether it has (or can load) children: only those have an expansion
    /// worth remembering.
    fn can_expand(&self) -> bool {
        self.item.has_children || self.children.as_ref().is_some_and(|c| !c.is_empty())
    }
}

/// A visible row: an item at a depth.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub key: String,
    pub depth: usize,
}

/// A list (a tree with no children) or a tree.
#[derive(Debug, Clone, Default)]
pub struct TreeModel {
    roots: Vec<String>,
    nodes: HashMap<String, Node>,
    /// Visible rows, rebuilt when the shape changes.
    rows: Vec<Row>,
    rows_dirty: bool,
    /// Bumped on every change, so views know to redraw.
    pub version: u64,
    /// Bumped only by changes that can move or resize rows: rows added,
    /// removed, reordered or indented differently, or an item changed in a
    /// way [`Item::same_layout`] notices. Changing `current`, a reveal, or an
    /// item's look leaves it alone, so views that measure their rows know
    /// when they needn't. Which rows changed size: [`TreeModel::layout_stamp`].
    pub layout_version: u64,
    /// The item last revealed by [`Change::Reveal`], to scroll to and
    /// select, and a count of reveals so views scroll once for each.
    pub reveal: Option<String>,
    pub reveal_seq: u64,
    /// A reveal waiting for its item to load: the key and its ancestors.
    pending_reveal: Option<(String, Vec<String>)>,
    /// The current item ([`Change::Current`]), drawn apart from the
    /// selection, and a count of the times it asked to be scrolled to.
    pub current: Option<String>,
    pub current_seq: u64,
    /// Whether any item wraps (since the last [`Change::Set`]), so rows
    /// can differ in height and the view has to measure them.
    pub wraps: bool,
    /// Whether nodes that left the tree were open, by key, so a node that
    /// comes back (a filter cleared) is as the user left it. The oldest go
    /// first past [`REMEMBERED`].
    remembered: HashMap<String, bool>,
    remembered_order: std::collections::VecDeque<String>,
}

/// How many nodes that left a tree have their expansion remembered.
const REMEMBERED: usize = 10_000;

/// What the GUI should do after a change.
#[derive(Debug, Default, PartialEq)]
pub struct Effects {
    /// Ask Lua for these nodes' children.
    pub load: Vec<String>,
    /// Nodes the GUI expanded or collapsed itself (for a reveal), to tell
    /// Lua about.
    pub expanded: Vec<(String, bool)>,
    /// An item was revealed: select it.
    pub reveal: Option<String>,
}

impl Effects {
    fn extend(&mut self, other: Effects) {
        self.load.extend(other.load);
        self.expanded.extend(other.expanded);
        if other.reveal.is_some() {
            self.reveal = other.reveal;
        }
    }
}

impl TreeModel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    pub fn item(&self, key: &str) -> Option<&Item> {
        self.nodes.get(key).map(|n| &n.item)
    }

    /// The [`TreeModel::layout_version`] at which `key`'s item last changed
    /// in a way that can change its row's size: a row whose stamp is the same
    /// as when it was measured needn't be measured again.
    pub fn layout_stamp(&self, key: &str) -> u64 {
        self.nodes.get(key).map_or(0, |n| n.stamp)
    }

    /// A new layout stamp, for an item that changed size.
    fn next_stamp(&mut self) -> u64 {
        self.layout_version += 1;
        self.layout_version
    }

    pub fn is_expanded(&self, key: &str) -> bool {
        self.nodes.get(key).is_some_and(|n| n.expanded)
    }

    pub fn is_loading(&self, key: &str) -> bool {
        self.nodes.get(key).is_some_and(|n| n.loading)
    }

    pub fn parent(&self, key: &str) -> Option<&str> {
        self.nodes.get(key)?.parent.as_deref()
    }

    /// Insert an item (and any children it carries) under `parent`. Returns
    /// its key. A key already present elsewhere is moved. Children it
    /// carries that were in the tree before (in `old`) keep their state.
    fn insert(
        &mut self,
        item: Item,
        parent: Option<&str>,
        old: &HashMap<String, Node>,
        effects: &mut Effects,
    ) -> String {
        let key = item.key.clone();
        if self.nodes.contains_key(&key) {
            self.remove_subtree(&key);
        }
        // An item given again the same keeps its stamp, so its row keeps
        // its measured height.
        let stamp = match old.get(&key) {
            Some(o) if o.item.same_layout(&item) => o.stamp,
            _ => self.next_stamp(),
        };
        let mut item = keep_state(old, item);
        if !old.contains_key(&key)
            && let Some(&expanded) = self.remembered.get(&key)
        {
            let can_expand =
                item.has_children || item.children.as_ref().is_some_and(|c| !c.is_empty());
            item.expanded = expanded && can_expand;
        }
        self.wraps |= item.wrap;
        let given = item.children.take();
        let mut node = Node {
            expanded: item.expanded,
            item,
            parent: parent.map(str::to_string),
            children: None,
            loading: false,
            stamp,
        };
        if let Some(given) = given {
            let keys = given
                .into_iter()
                .map(|c| self.insert(c, Some(&key), old, effects))
                .collect();
            node.children = Some(keys);
        }
        if node.expanded && node.children.is_none() && node.item.has_children {
            node.loading = true;
            effects.load.push(key.clone());
        }
        self.nodes.insert(key.clone(), node);
        key
    }

    /// Remove a node and everything under it, and take it out of its
    /// parent's children.
    fn remove_subtree(&mut self, key: &str) {
        self.remove_subtrees([key]);
    }

    /// Remove nodes and everything under them, and take them out of their
    /// parents' children: one pass over each parent's list, however many
    /// of its children go, so removing half of a big list isn't quadratic.
    fn remove_subtrees<'a>(&mut self, keys: impl IntoIterator<Item = &'a str>) {
        let mut gone: HashMap<Option<String>, HashSet<String>> = HashMap::new();
        for key in keys {
            // A key already gone (or under one removed before it) is a no-op.
            let Some(node) = self.nodes.get(key) else {
                continue;
            };
            gone.entry(node.parent.clone())
                .or_default()
                .insert(key.to_string());
            self.drop_nodes(key);
        }
        for (parent, keys) in gone {
            match parent {
                Some(parent) => {
                    if let Some(c) = self
                        .nodes
                        .get_mut(&parent)
                        .and_then(|p| p.children.as_mut())
                    {
                        c.retain(|k| !keys.contains(k));
                    }
                }
                None => self.roots.retain(|k| !keys.contains(k)),
            }
        }
    }

    /// What [`Change::Remove`] does, for any number of keys.
    fn remove_keys(&mut self, keys: &[String]) {
        self.remove_subtrees(keys.iter().map(String::as_str));
        self.rows_dirty = true;
    }

    /// Remove several keys at once, as that many [`Change::Remove`]s would.
    pub fn remove_all(&mut self, keys: &[String]) -> Effects {
        let mut effects = Effects::default();
        self.version += 1;
        self.remove_keys(keys);
        if self.pending_reveal.is_some() {
            self.try_reveal(&mut effects);
        }
        effects
    }

    /// Move a node and everything under it out of the tree into `into`,
    /// leaving its parent's list alone.
    fn take_nodes(&mut self, key: &str, into: &mut HashMap<String, Node>) {
        if let Some(node) = self.nodes.remove(key) {
            for child in node.children.iter().flatten() {
                self.take_nodes(child, into);
            }
            into.insert(key.to_string(), node);
        }
    }

    /// Forget a node and everything under it, leaving its parent's list alone.
    fn drop_nodes(&mut self, key: &str) {
        if let Some(node) = self.nodes.remove(key) {
            if node.can_expand() {
                self.remember(key, node.expanded);
            }
            for child in node.children.unwrap_or_default() {
                self.drop_nodes(&child);
            }
        }
    }

    /// Note whether a node that left the tree was open.
    fn remember(&mut self, key: &str, expanded: bool) {
        if self.remembered.insert(key.to_string(), expanded).is_none() {
            self.remembered_order.push_back(key.to_string());
            while self.remembered_order.len() > REMEMBERED {
                if let Some(k) = self.remembered_order.pop_front() {
                    self.remembered.remove(&k);
                }
            }
        }
    }

    /// Remember the nodes of `old` that didn't come back.
    fn remember_gone(&mut self, old: &HashMap<String, Node>) {
        for (key, node) in old {
            if node.can_expand() && !self.nodes.contains_key(key) {
                self.remember(key, node.expanded);
            }
        }
    }

    fn children_mut(&mut self, parent: Option<&str>) -> Option<&mut Vec<String>> {
        match parent {
            None => Some(&mut self.roots),
            Some(p) => {
                let node = self.nodes.get_mut(p)?;
                Some(node.children.get_or_insert_with(Vec::new))
            }
        }
    }

    pub fn apply(&mut self, change: Change) -> Effects {
        let mut effects = Effects::default();
        self.version += 1;
        match change {
            Change::Set(items) => {
                // Items that are still there keep their state and what was
                // loaded under them, so a refresh doesn't fold the tree up.
                let old = std::mem::take(&mut self.nodes);
                self.roots.clear();
                self.wraps = false;
                for item in items {
                    let k = self.insert(item, None, &old, &mut effects);
                    self.roots.push(k);
                }
                self.remember_gone(&old);
                self.rows_dirty = true;
            }
            Change::Splice {
                parent,
                at,
                delete,
                items,
            } => {
                let Some(list) = self.children_mut(parent.as_deref()) else {
                    return effects;
                };
                let at = at.min(list.len());
                let end = (at + delete).min(list.len());
                let removed: Vec<String> = list.drain(at..end).collect();
                // An item spliced back in keeps its state.
                let mut old = HashMap::new();
                for key in removed {
                    self.take_nodes(&key, &mut old);
                }
                let mut keys = Vec::new();
                for item in items {
                    keys.push(self.insert(item, parent.as_deref(), &old, &mut effects));
                }
                if let Some(list) = self.children_mut(parent.as_deref()) {
                    let at = at.min(list.len());
                    list.splice(at..at, keys);
                }
                self.remember_gone(&old);
                self.rows_dirty = true;
            }
            Change::Update(item) => {
                let item = *item;
                self.wraps |= item.wrap;
                let resized = self
                    .nodes
                    .get(&item.key)
                    .is_some_and(|n| !n.item.same_layout(&item));
                let stamp = if resized {
                    Some(self.next_stamp())
                } else {
                    None
                };
                if let Some(node) = self.nodes.get_mut(&item.key) {
                    let had = node.item.has_children;
                    node.item = Item {
                        children: None,
                        ..item
                    };
                    if let Some(stamp) = stamp {
                        node.stamp = stamp;
                    }
                    if had != node.item.has_children {
                        self.rows_dirty = true;
                    }
                }
            }
            Change::Remove(key) => self.remove_keys(std::slice::from_ref(&key)),
            Change::Children { parent, items } => {
                let Some(node) = self.nodes.get_mut(&parent) else {
                    return effects;
                };
                node.loading = false;
                // Children that are still there keep their state and what was
                // loaded under them, so refreshing a directory doesn't fold up
                // the folders inside it.
                let mut old = HashMap::new();
                for key in node.children.take().unwrap_or_default() {
                    self.take_nodes(&key, &mut old);
                }
                let keys: Vec<String> = items
                    .into_iter()
                    .map(|item| self.insert(item, Some(&parent), &old, &mut effects))
                    .collect();
                if let Some(node) = self.nodes.get_mut(&parent) {
                    node.item.has_children = !keys.is_empty() || node.item.has_children;
                    node.children = Some(keys);
                }
                self.remember_gone(&old);
                self.rows_dirty = true;
            }
            Change::Unload(key) => {
                let Some(node) = self.nodes.get_mut(&key) else {
                    return effects;
                };
                let children = node.children.take().unwrap_or_default();
                node.loading = false;
                let reload = node.expanded && node.item.has_children;
                for child in children {
                    self.drop_nodes(&child);
                }
                if reload {
                    if let Some(node) = self.nodes.get_mut(&key) {
                        node.loading = true;
                    }
                    effects.load.push(key);
                }
                self.rows_dirty = true;
            }
            Change::Expand { key, expanded } => {
                return self.set_expanded(&key, expanded);
            }
            Change::Reveal { key, path } => {
                self.pending_reveal = Some((key, path));
            }
            Change::Current { key, scroll } => {
                if let Some(k) = &key {
                    self.open_parents(k, &mut effects);
                    if scroll {
                        self.current_seq += 1;
                    }
                }
                self.current = key;
            }
            Change::SetText(_)
            | Change::Append(_)
            | Change::LogAppend(_)
            | Change::LogClear
            | Change::LogMaxLines(_) => {}
        }
        if self.pending_reveal.is_some() {
            self.try_reveal(&mut effects);
        }
        effects
    }

    /// Carry on with a pending reveal: reveal the item if it's here, else
    /// expand the next ancestor on its path that's here, loading it.
    fn try_reveal(&mut self, effects: &mut Effects) {
        let Some((key, path)) = self.pending_reveal.clone() else {
            return;
        };
        if self.nodes.contains_key(&key) {
            self.open_parents(&key, effects);
            self.pending_reveal = None;
            self.reveal = Some(key.clone());
            self.reveal_seq += 1;
            effects.reveal = Some(key);
            self.rows_dirty = true;
            return;
        }
        for p in &path {
            let Some(node) = self.nodes.get_mut(p) else {
                // Not here yet: wait for its parent's children.
                return;
            };
            if !node.expanded {
                node.expanded = true;
                effects.expanded.push((p.clone(), true));
                self.rows_dirty = true;
            }
            if node.children.is_none() {
                if !node.loading {
                    node.loading = true;
                    effects.load.push(p.clone());
                }
                return;
            }
            if node.loading {
                return;
            }
        }
        // Everything on the way is loaded and the item isn't there.
        self.pending_reveal = None;
    }

    /// Expand the way down to a node, noting the nodes opened.
    fn open_parents(&mut self, key: &str, effects: &mut Effects) {
        let mut at = self.parent(key).map(str::to_string);
        while let Some(p) = at {
            if let Some(node) = self.nodes.get_mut(&p)
                && !node.expanded
            {
                node.expanded = true;
                effects.expanded.push((p.clone(), true));
                self.rows_dirty = true;
            }
            at = self.parent(&p).map(str::to_string);
        }
    }

    /// Expand or collapse a node. Expanding one whose children haven't been
    /// loaded asks for them.
    pub fn set_expanded(&mut self, key: &str, expanded: bool) -> Effects {
        let mut effects = Effects::default();
        let Some(node) = self.nodes.get_mut(key) else {
            return effects;
        };
        if !node.item.has_children && node.children.as_ref().is_none_or(Vec::is_empty) {
            return effects;
        }
        node.expanded = expanded;
        if expanded && node.children.is_none() && !node.loading {
            node.loading = true;
            effects.load.push(key.to_string());
        }
        self.version += 1;
        self.rows_dirty = true;
        self.rows();
        effects
    }

    /// The visible rows, in order.
    pub fn rows(&mut self) -> &[Row] {
        if self.rows_dirty {
            self.rows_dirty = false;
            let mut rows = Vec::with_capacity(self.roots.len());
            let mut stack: Vec<(String, usize)> =
                self.roots.iter().rev().map(|k| (k.clone(), 0)).collect();
            while let Some((key, depth)) = stack.pop() {
                let Some(node) = self.nodes.get(&key) else {
                    continue;
                };
                if node.expanded
                    && let Some(children) = &node.children
                {
                    stack.extend(children.iter().rev().map(|k| (k.clone(), depth + 1)));
                }
                rows.push(Row { key, depth });
            }
            if rows != self.rows {
                self.layout_version += 1;
            }
            self.rows = rows;
        }
        &self.rows
    }

    /// The visible rows as of the last change. Call [`TreeModel::rows`] (or
    /// let [`Models::apply`] do it) after changing the model.
    pub fn visible_rows(&self) -> &[Row] {
        debug_assert!(!self.rows_dirty, "rows read before refreshing");
        &self.rows
    }
}

/// A Markdown text, appended to as an agent streams its answer.
#[derive(Debug, Clone, Default)]
pub struct TextModel {
    pub text: String,
    pub version: u64,
}

/// All the models of one Neovim.
#[derive(Debug, Default)]
pub struct Models {
    pub trees: HashMap<u64, TreeModel>,
    pub texts: HashMap<u64, TextModel>,
    pub logs: HashMap<u64, crate::log::LogModel>,
    /// Goes up each time a model is dropped, so views can forget their
    /// per-model state.
    pub drops: u64,
}

impl Models {
    /// Whether a model with this id exists.
    pub fn contains(&self, model: u64) -> bool {
        self.trees.contains_key(&model)
            || self.texts.contains_key(&model)
            || self.logs.contains_key(&model)
    }

    /// Apply an op. Returns what the GUI should do: the keys whose children
    /// to ask for, and so on.
    pub fn apply(&mut self, op: ModelOp) -> Effects {
        let mut load = Effects::default();
        if op.drop {
            self.trees.remove(&op.model);
            self.texts.remove(&op.model);
            self.logs.remove(&op.model);
            self.drops += 1;
            return load;
        }
        let mut changes = op.changes.into_iter().peekable();
        while let Some(change) = changes.next() {
            match change {
                // A run of removals (a git status refresh, a folder
                // collapsing) goes in one pass over each parent's children.
                Change::Remove(key) if matches!(changes.peek(), Some(Change::Remove(_))) => {
                    let mut keys = vec![key];
                    while let Some(Change::Remove(_)) = changes.peek() {
                        if let Some(Change::Remove(k)) = changes.next() {
                            keys.push(k);
                        }
                    }
                    let effects = self.trees.entry(op.model).or_default().remove_all(&keys);
                    load.extend(effects);
                }
                Change::SetText(text) => {
                    let m = self.texts.entry(op.model).or_default();
                    m.text = text;
                    m.version += 1;
                }
                Change::Append(text) => {
                    let m = self.texts.entry(op.model).or_default();
                    m.text.push_str(&text);
                    m.version += 1;
                }
                Change::LogAppend(text) => self.logs.entry(op.model).or_default().append(&text),
                Change::LogClear => self.logs.entry(op.model).or_default().clear(),
                Change::LogMaxLines(max) => {
                    self.logs.entry(op.model).or_default().set_max_lines(max)
                }
                change => {
                    let effects = self.trees.entry(op.model).or_default().apply(change);
                    load.extend(effects);
                }
            }
        }
        // Flatten once per batch, not per change.
        if let Some(tree) = self.trees.get_mut(&op.model) {
            tree.rows();
        }
        load
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str) -> Item {
        Item {
            key: key.into(),
            text: vec![Span::plain(key)],
            ..Default::default()
        }
    }

    fn dir(key: &str) -> Item {
        Item {
            has_children: true,
            ..item(key)
        }
    }

    fn keys(m: &mut TreeModel) -> Vec<String> {
        m.rows()
            .iter()
            .map(|r| format!("{}{}", "  ".repeat(r.depth), r.key))
            .collect()
    }

    #[test]
    fn a_list_is_a_flat_tree() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![item("a"), item("b"), item("c")]));
        assert_eq!(keys(&mut m), ["a", "b", "c"]);
        m.apply(Change::Splice {
            parent: None,
            at: 1,
            delete: 1,
            items: vec![item("x"), item("y")],
        });
        assert_eq!(keys(&mut m), ["a", "x", "y", "c"]);
        m.apply(Change::Remove("a".into()));
        assert_eq!(keys(&mut m), ["x", "y", "c"]);
        m.apply(Change::Update(Box::new(Item {
            desc: vec![Span::plain("changed")],
            ..item("y")
        })));
        assert_eq!(m.item("y").unwrap().desc, vec![Span::plain("changed")]);
        // Appending is a splice past the end.
        m.apply(Change::Splice {
            parent: None,
            at: usize::MAX,
            delete: 0,
            items: vec![item("z")],
        });
        assert_eq!(keys(&mut m), ["x", "y", "c", "z"]);
    }

    #[test]
    fn layout_version_moves_only_for_changes_that_resize_rows() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![item("a"), item("b"), dir("c")]));
        m.rows();
        let (v, a, b) = (m.layout_version, m.layout_stamp("a"), m.layout_stamp("b"));

        // The current item, a reveal, a look: nothing to measure again.
        m.apply(Change::Current {
            key: Some("b".into()),
            scroll: true,
        });
        m.apply(Change::Reveal {
            key: "a".into(),
            path: vec![],
        });
        m.apply(Change::Update(Box::new(Item {
            tooltip: Some("tip".into()),
            icon_hl: Some("Error".into()),
            ..item("a")
        })));
        // The same items again, as a refresh sends them.
        m.apply(Change::Set(vec![item("a"), item("b"), dir("c")]));
        m.rows();
        assert_eq!(m.layout_version, v);
        assert_eq!((m.layout_stamp("a"), m.layout_stamp("b")), (a, b));

        // One item's text: only its stamp moves.
        m.apply(Change::Set(vec![
            item("a"),
            Item {
                text: vec![Span::plain("longer")],
                ..item("b")
            },
            dir("c"),
        ]));
        m.rows();
        assert!(m.layout_version > v);
        assert_eq!(m.layout_stamp("a"), a);
        assert!(m.layout_stamp("b") > b);

        // An update that changes the badge.
        let v = m.layout_version;
        m.apply(Change::Update(Box::new(Item {
            badge: vec![Span::plain("3")],
            ..item("a")
        })));
        assert!(m.layout_version > v && m.layout_stamp("a") > a);

        // Rows coming, going or moving.
        let v = m.layout_version;
        m.apply(Change::Remove("a".into()));
        m.rows();
        assert!(m.layout_version > v);
        let v = m.layout_version;
        m.set_expanded("c", true);
        m.apply(Change::Children {
            parent: "c".into(),
            items: vec![item("c/x")],
        });
        m.rows();
        assert!(m.layout_version > v);
    }

    #[test]
    fn refreshing_children_keeps_folders_open_below() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![dir("/")]));
        m.set_expanded("/", true);
        m.apply(Change::Children {
            parent: "/".into(),
            items: vec![dir("/src"), item("/a")],
        });
        m.set_expanded("/src", true);
        m.apply(Change::Children {
            parent: "/src".into(),
            items: vec![dir("/src/sub"), item("/src/x")],
        });
        m.set_expanded("/src/sub", true);
        m.apply(Change::Children {
            parent: "/src/sub".into(),
            items: vec![item("/src/sub/y")],
        });
        // A file appears in "/": the folders inside stay open and loaded.
        let e = m.apply(Change::Children {
            parent: "/".into(),
            items: vec![item("/0"), dir("/src"), item("/a")],
        });
        assert!(e.load.is_empty(), "{:?}", e.load);
        assert_eq!(
            keys(&mut m),
            [
                "/",
                "  /0",
                "  /src",
                "    /src/sub",
                "      /src/sub/y",
                "    /src/x",
                "  /a"
            ]
        );
        // A folder that went away takes its children with it, and one that
        // became a file loses them.
        m.apply(Change::Children {
            parent: "/".into(),
            items: vec![item("/src")],
        });
        assert_eq!(keys(&mut m), ["/", "  /src"]);
        assert!(m.item("/src/x").is_none());
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn expanding_an_unloaded_node_asks_for_children_once() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![dir("src"), item("README")]));
        let e = m.set_expanded("src", true);
        assert_eq!(e.load, ["src"]);
        assert!(m.is_loading("src"));
        // A second click while loading doesn't ask again.
        m.set_expanded("src", false);
        assert_eq!(m.set_expanded("src", true).load, Vec::<String>::new());
        m.apply(Change::Children {
            parent: "src".into(),
            items: vec![item("src/main.rs"), dir("src/ui")],
        });
        assert!(!m.is_loading("src"));
        assert_eq!(keys(&mut m), ["src", "  src/main.rs", "  src/ui", "README"]);
        m.set_expanded("src", false);
        assert_eq!(keys(&mut m), ["src", "README"]);
        // Loaded once: expanding again needs nothing.
        assert!(m.set_expanded("src", true).load.is_empty());
    }

    #[test]
    fn items_can_start_expanded_with_children() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![Item {
            expanded: true,
            children: Some(vec![item("a"), item("b")]),
            ..item("Staged")
        }]));
        assert_eq!(keys(&mut m), ["Staged", "  a", "  b"]);
    }

    #[test]
    fn set_keeps_expanded_nodes_open() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![dir("src"), item("x")]));
        m.set_expanded("src", true);
        m.apply(Change::Children {
            parent: "src".into(),
            items: vec![item("src/a")],
        });
        let e = m.apply(Change::Set(vec![dir("src"), item("y")]));
        // Stays open with the children it had; the plugin refreshes them
        // with Children if they changed.
        assert!(e.load.is_empty());
        assert_eq!(keys(&mut m), ["src", "  src/a", "y"]);
    }

    #[test]
    fn unloaded_children_load_again() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![dir("a"), dir("b")]));
        for k in ["a", "b"] {
            m.set_expanded(k, true);
            m.apply(Change::Children {
                parent: k.into(),
                items: vec![item(&format!("{k}/x"))],
            });
        }
        m.set_expanded("b", false);
        // Open: loads again now.
        assert_eq!(m.apply(Change::Unload("a".into())).load, ["a"]);
        assert_eq!(keys(&mut m), ["a", "b"]);
        assert!(m.is_loading("a"));
        // Closed: on the next open.
        assert!(m.apply(Change::Unload("b".into())).load.is_empty());
        assert_eq!(m.set_expanded("b", true).load, ["b"]);
    }

    #[test]
    fn nodes_that_leave_and_come_back_keep_their_expansion() {
        // A filter takes "src" out and puts it back: it's open again, and
        // "lib", which the user closed, stays closed though it starts open.
        let lib = || Item {
            expanded: true,
            ..dir("lib")
        };
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![dir("src"), lib(), item("x")]));
        m.set_expanded("src", true);
        m.set_expanded("lib", false);
        m.apply(Change::Children {
            parent: "src".into(),
            items: vec![item("src/a")],
        });
        m.apply(Change::Set(vec![item("x")]));
        assert_eq!(keys(&mut m), ["x"]);
        let e = m.apply(Change::Set(vec![dir("src"), lib(), item("x")]));
        // Open, so its children load again.
        assert_eq!(e.load, ["src"]);
        assert!(m.is_expanded("src") && !m.is_expanded("lib"));
        // Removed one by one, too.
        m.set_expanded("lib", true);
        m.apply(Change::Remove("lib".into()));
        m.apply(Change::Splice {
            parent: None,
            at: 0,
            delete: 0,
            items: vec![dir("lib")],
        });
        assert!(m.is_expanded("lib"));
    }

    #[test]
    fn reveal_expands_ancestors() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![Item {
            children: Some(vec![Item {
                children: Some(vec![item("a/b/c")]),
                ..dir("a/b")
            }]),
            ..dir("a")
        }]));
        assert_eq!(keys(&mut m), ["a"]);
        let e = m.apply(Change::Reveal {
            key: "a/b/c".into(),
            path: vec![],
        });
        assert_eq!(keys(&mut m), ["a", "  a/b", "    a/b/c"]);
        assert_eq!(m.reveal.as_deref(), Some("a/b/c"));
        assert_eq!(e.reveal.as_deref(), Some("a/b/c"));
        assert_eq!(e.expanded, [("a/b".into(), true), ("a".into(), true)]);
    }

    #[test]
    fn current_opens_parents_but_leaves_the_selection() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![
            Item {
                children: Some(vec![Item {
                    children: Some(vec![item("a/b/c")]),
                    ..dir("a/b")
                }]),
                ..dir("a")
            },
            item("z"),
        ]));
        let e = m.apply(Change::Current {
            key: Some("a/b/c".into()),
            scroll: false,
        });
        assert_eq!(keys(&mut m), ["a", "  a/b", "    a/b/c", "z"]);
        assert_eq!(m.current.as_deref(), Some("a/b/c"));
        assert_eq!(e.expanded, [("a/b".into(), true), ("a".into(), true)]);
        // Not a reveal: nothing is selected, nothing scrolls.
        assert_eq!(e.reveal, None);
        assert_eq!(m.reveal, None);
        assert_eq!(m.current_seq, 0);

        // The user closes a parent; marking it current again with scroll
        // opens it and asks to scroll once.
        m.set_expanded("a", false);
        let e = m.apply(Change::Current {
            key: Some("a/b/c".into()),
            scroll: true,
        });
        assert_eq!(e.expanded, [("a".into(), true)]);
        assert_eq!(m.current_seq, 1);

        // It survives a refresh by key, and can be cleared.
        m.apply(Change::Set(vec![item("z"), dir("a")]));
        assert_eq!(m.current.as_deref(), Some("a/b/c"));
        m.apply(Change::Current {
            key: None,
            scroll: true,
        });
        assert_eq!(m.current, None);
        assert_eq!(m.current_seq, 1);
    }

    #[test]
    fn current_on_a_missing_key_is_kept_for_when_it_arrives() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![dir("a")]));
        let e = m.apply(Change::Current {
            key: Some("a/x".into()),
            scroll: true,
        });
        assert_eq!(e, Effects::default());
        assert_eq!(m.current.as_deref(), Some("a/x"));
        m.apply(Change::Children {
            parent: "a".into(),
            items: vec![item("a/x")],
        });
        assert_eq!(m.current.as_deref(), Some("a/x"));
    }

    #[test]
    fn wrapping_items_are_noted() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![item("a"), item("b")]));
        assert!(!m.wraps);
        m.apply(Change::Update(Box::new(Item {
            wrap: true,
            ..item("b")
        })));
        assert!(m.wraps);
        m.apply(Change::Set(vec![item("a")]));
        assert!(!m.wraps);
        m.apply(Change::Set(vec![Item {
            children: Some(vec![Item {
                wrap: true,
                ..item("a/1")
            }]),
            ..dir("a")
        }]));
        assert!(m.wraps, "children count too");
    }

    #[test]
    fn decodes_item_styles_and_current() {
        let v = Value::Map(vec![
            ("key".into(), "k".into()),
            ("mono".into(), true.into()),
            ("wrap".into(), true.into()),
        ]);
        let i = Item::decode(&v).unwrap();
        assert!(i.mono && i.wrap);
        let plain = Item::decode(&Value::Map(vec![("key".into(), "k".into())])).unwrap();
        assert!(!plain.mono && !plain.wrap);
        let c = |pairs: Vec<(&str, Value)>| {
            decode_change(&Value::Map(
                pairs.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            ))
        };
        assert_eq!(
            c(vec![
                ("k", "current".into()),
                ("key", 3.into()),
                ("scroll", true.into())
            ]),
            Some(Change::Current {
                key: Some("3".into()),
                scroll: true
            })
        );
        assert_eq!(
            c(vec![("k", "current".into())]),
            Some(Change::Current {
                key: None,
                scroll: false
            })
        );
    }

    #[test]
    fn reveal_loads_the_way_to_a_node_that_isnt_there_yet() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![dir("2024"), dir("2025")]));
        let e = m.apply(Change::Reveal {
            key: "2025/day3/part1".into(),
            path: vec!["2025".into(), "2025/day3".into()],
        });
        assert_eq!(e.load, ["2025"]);
        assert_eq!(e.reveal, None);
        assert_eq!(e.expanded, [("2025".into(), true)]);
        let e = m.apply(Change::Children {
            parent: "2025".into(),
            items: vec![dir("2025/day1"), dir("2025/day3")],
        });
        assert_eq!(e.load, ["2025/day3"]);
        let e = m.apply(Change::Children {
            parent: "2025/day3".into(),
            items: vec![item("2025/day3/part1"), item("2025/day3/part2")],
        });
        assert_eq!(e.reveal.as_deref(), Some("2025/day3/part1"));
        assert_eq!(
            keys(&mut m),
            [
                "2024",
                "2025",
                "  2025/day1",
                "  2025/day3",
                "    2025/day3/part1",
                "    2025/day3/part2"
            ]
        );
        // A key that never turns up stops waiting once its path is loaded.
        let e = m.apply(Change::Reveal {
            key: "2025/day9".into(),
            path: vec!["2025".into()],
        });
        assert_eq!(e.reveal, None);
        assert!(m.pending_reveal.is_none());
    }

    /// A small tree given whole on every refresh, as a plugin with all its
    /// data in memory does: what the user opened stays open.
    #[test]
    fn whole_trees_given_again_keep_what_the_user_opened() {
        let tree = |badge: &str| {
            vec![Item {
                expanded: true,
                children: Some(vec![
                    Item {
                        children: Some(vec![Item {
                            badge: vec![Span::plain(badge)],
                            ..item("2025/1/a")
                        }]),
                        ..dir("2025/1")
                    },
                    Item {
                        children: Some(vec![item("2025/2/a")]),
                        ..dir("2025/2")
                    },
                ]),
                ..dir("2025")
            }]
        };
        let mut m = TreeModel::new();
        m.apply(Change::Set(tree("old")));
        // `expanded` is where it starts.
        assert_eq!(keys(&mut m), ["2025", "  2025/1", "  2025/2"]);
        m.set_expanded("2025/1", true);
        m.apply(Change::Set(tree("new")));
        assert_eq!(
            keys(&mut m),
            ["2025", "  2025/1", "    2025/1/a", "  2025/2"]
        );
        assert_eq!(m.item("2025/1/a").unwrap().badge, vec![Span::plain("new")]);
        // The user closes the top: giving it again with `expanded = true`
        // doesn't open it.
        m.set_expanded("2025", false);
        m.apply(Change::Set(tree("newer")));
        assert_eq!(keys(&mut m), ["2025"]);
        // The plugin can still open and close nodes itself.
        m.apply(Change::Expand {
            key: "2025".into(),
            expanded: true,
        });
        assert_eq!(
            keys(&mut m),
            ["2025", "  2025/1", "    2025/1/a", "  2025/2"]
        );
        // And Children with their own children keep state the same way.
        m.apply(Change::Children {
            parent: "2025".into(),
            items: tree("x").remove(0).children.unwrap(),
        });
        assert_eq!(
            keys(&mut m),
            ["2025", "  2025/1", "    2025/1/a", "  2025/2"]
        );
    }

    #[test]
    fn updates_and_splices_keep_expansion() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![Item {
            children: Some(vec![item("d/x")]),
            ..dir("d")
        }]));
        m.set_expanded("d", true);
        m.apply(Change::Update(Box::new(Item {
            expanded: false,
            desc: vec![Span::plain("2")],
            ..dir("d")
        })));
        assert_eq!(keys(&mut m), ["d", "  d/x"]);
        m.apply(Change::Splice {
            parent: None,
            at: 0,
            delete: 1,
            items: vec![dir("d")],
        });
        assert_eq!(keys(&mut m), ["d", "  d/x"]);
    }

    #[test]
    fn splicing_children_and_removing_subtrees() {
        let mut m = TreeModel::new();
        m.apply(Change::Set(vec![dir("d")]));
        m.set_expanded("d", true);
        m.apply(Change::Children {
            parent: "d".into(),
            items: vec![item("d/1"), item("d/2")],
        });
        m.apply(Change::Splice {
            parent: Some("d".into()),
            at: 1,
            delete: 0,
            items: vec![item("d/1.5")],
        });
        assert_eq!(keys(&mut m), ["d", "  d/1", "  d/1.5", "  d/2"]);
        m.apply(Change::Remove("d".into()));
        assert!(keys(&mut m).is_empty());
        assert_eq!(m.len(), 0, "children went with their parent");
    }

    #[test]
    fn removals_in_one_op_leave_the_model_as_one_at_a_time_would() {
        // Roots r0..r29; every third is a folder with children, some with
        // grandchildren, opened.
        let build = || {
            let mut models = Models::default();
            let roots = (0..30)
                .map(|i| {
                    let key = format!("r{i}");
                    if i % 3 != 0 {
                        return item(&key);
                    }
                    let kids = (0..6)
                        .map(|j| {
                            let kid = format!("{key}/{j}");
                            if j % 2 == 0 {
                                Item {
                                    expanded: true,
                                    children: Some(vec![
                                        item(&format!("{kid}/a")),
                                        item(&format!("{kid}/b")),
                                    ]),
                                    ..dir(&kid)
                                }
                            } else {
                                item(&kid)
                            }
                        })
                        .collect();
                    Item {
                        expanded: true,
                        children: Some(kids),
                        ..dir(&key)
                    }
                })
                .collect();
            models.apply(ModelOp {
                model: 1,
                changes: vec![Change::Set(roots)],
                drop: false,
            });
            models
        };
        let remove = |k: &str| Change::Remove(k.into());
        // Roots and children; a child before its folder and a folder before
        // its child; the same key twice; a key that isn't there; and an
        // update in the middle, which splits the run.
        let mut changes: Vec<Change> = (0..30)
            .step_by(2)
            .map(|i| remove(&format!("r{i}")))
            .collect();
        changes.extend([
            remove("r3/1"),
            remove("r3/2/a"),
            remove("r3/4"),
            remove("r3/4/b"),
            remove("r9/0/b"),
            remove("r9/0"),
            remove("r1"),
            remove("r1"),
            remove("nope"),
            Change::Update(Box::new(item("r5"))),
            remove("r15/3"),
            remove("r15/5"),
            remove("r21/2/a"),
        ]);

        let changes_keys: Vec<String> = changes
            .iter()
            .filter_map(|c| match c {
                Change::Remove(k) => Some(k.clone()),
                _ => None,
            })
            .collect();
        let mut batched = build();
        batched.apply(ModelOp {
            model: 1,
            changes: changes.clone(),
            drop: false,
        });
        let mut one_by_one = build();
        for change in changes {
            one_by_one.apply(ModelOp {
                model: 1,
                changes: vec![change],
                drop: false,
            });
        }

        // What's left is the tree without the removed keys and what's
        // under them (keys are paths).
        let removed: Vec<&String> = changes_keys.iter().collect();
        let expected: Vec<String> = keys(build().trees.get_mut(&1).unwrap())
            .into_iter()
            .filter(|row| {
                let k = row.trim_start();
                !removed
                    .iter()
                    .any(|r| k == r.as_str() || k.starts_with(&format!("{r}/")))
            })
            .collect();
        let a = batched.trees.get_mut(&1).unwrap();
        let b = one_by_one.trees.get_mut(&1).unwrap();
        assert_eq!(keys(a), expected);
        assert_eq!(keys(b), expected);
        assert!(!expected.is_empty());
        assert_eq!(a.roots, b.roots);
        // No list still holds a key that's gone.
        let listed = a
            .roots
            .iter()
            .chain(a.nodes.values().flat_map(|n| n.children.iter().flatten()));
        for key in listed {
            assert!(a.nodes.contains_key(key), "{key} is listed but gone");
        }
        assert_eq!(a.len(), b.len());
        for key in b.nodes.keys() {
            assert_eq!(a.item(key), b.item(key), "{key}");
            assert_eq!(a.parent(key), b.parent(key), "{key}");
            assert_eq!(a.is_expanded(key), b.is_expanded(key), "{key}");
            assert_eq!(a.nodes[key].children, b.nodes[key].children, "{key}");
        }
        assert_eq!(a.remembered, b.remembered);
        assert_eq!(a.remembered_order, b.remembered_order);
    }

    #[test]
    fn removing_half_of_a_big_list_is_not_quadratic() {
        let n = 50_000;
        let mut models = Models::default();
        models.apply(ModelOp {
            model: 1,
            changes: vec![Change::Set(
                (0..n).map(|i| item(&format!("file{i}"))).collect(),
            )],
            drop: false,
        });
        let start = std::time::Instant::now();
        models.apply(ModelOp {
            model: 1,
            changes: (0..n)
                .step_by(2)
                .map(|i| Change::Remove(format!("file{i}")))
                .collect(),
            drop: false,
        });
        let took = start.elapsed();
        let m = models.trees.get_mut(&1).unwrap();
        assert_eq!(m.rows().len(), n / 2);
        assert_eq!(m.rows()[0].key, "file1");
        // One at a time this took over a second in a release build.
        assert!(took.as_millis() < 1500, "took {took:?}");
    }

    #[test]
    fn a_hundred_thousand_rows_flatten_quickly() {
        let mut m = TreeModel::new();
        let items: Vec<Item> = (0..100_000).map(|i| item(&format!("file{i}"))).collect();
        let start = std::time::Instant::now();
        m.apply(Change::Set(items));
        assert_eq!(m.rows().len(), 100_000);
        let one = Item {
            desc: vec![Span::plain("M")],
            ..item("file500")
        };
        m.apply(Change::Update(Box::new(one)));
        assert_eq!(m.rows().len(), 100_000);
        let took = start.elapsed();
        // Generous for a debug build on a slow machine; release is ~20x faster.
        assert!(took.as_millis() < 1500, "took {took:?}");
    }

    #[test]
    fn a_log_append_that_is_not_utf8_is_kept() {
        // A msgpack str whose bytes aren't UTF-8, as Neovim sends one.
        let mut bytes: &[u8] = b"\xa7caf\xe9 ok";
        let text = rmpv::decode::read_value(&mut bytes).unwrap();
        let change = Value::Map(vec![("k".into(), "log".into()), ("text".into(), text)]);
        let Some(Change::LogAppend(text)) = decode_change(&change) else {
            panic!("dropped")
        };
        assert_eq!(text, "caf\u{fffd} ok");
    }

    #[test]
    fn decodes_model_ops() {
        let v = Value::Map(vec![
            ("op".into(), "model".into()),
            ("id".into(), 3.into()),
            (
                "changes".into(),
                Value::Array(vec![
                    Value::Map(vec![
                        ("k".into(), "set".into()),
                        (
                            "items".into(),
                            Value::Array(vec![Value::Map(vec![
                                ("key".into(), 12.into()),
                                ("has_children".into(), true.into()),
                            ])]),
                        ),
                    ]),
                    Value::Map(vec![
                        ("k".into(), "append".into()),
                        ("text".into(), "hi".into()),
                    ]),
                    Value::Map(vec![("k".into(), "nonsense".into())]),
                ]),
            ),
        ]);
        let op = ModelOp::decode(&v).unwrap();
        assert_eq!(op.model, 3);
        assert_eq!(op.changes.len(), 2);
        let Change::Set(items) = &op.changes[0] else {
            panic!()
        };
        assert_eq!(items[0].key, "12");
        assert!(items[0].has_children);
        let mut models = Models::default();
        models.apply(op);
        assert_eq!(models.texts[&3].text, "hi");
        assert_eq!(models.texts[&3].text, "hi");
        assert_eq!(models.trees[&3].len(), 1);
    }
}
