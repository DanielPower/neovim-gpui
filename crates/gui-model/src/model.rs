//! Data models behind lists, trees and Markdown views.
//!
//! Plugins keep their bulk data here rather than in element trees, and change
//! it with small keyed operations: a git status refresh that changes three
//! files sends three updates, not the whole list. Trees load children lazily,
//! the first time a node is expanded. The GUI only draws the rows on screen,
//! from [`TreeModel::rows`].

use std::collections::HashMap;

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
    /// For trees: start expanded.
    pub expanded: bool,
    /// Children given up front, for small trees.
    pub children: Option<Vec<Item>>,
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
        })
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
    Update(Item),
    Remove(String),
    /// Set a node's children, e.g. after loading them.
    Children {
        parent: String,
        items: Vec<Item>,
    },
    /// Expand or collapse a node.
    Expand {
        key: String,
        expanded: bool,
    },
    /// Select (and scroll to) an item.
    Reveal(String),
    /// Text models: replace or add to the text.
    SetText(String),
    Append(String),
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
        "update" => Change::Update(Item::decode(get(v, "item")?)?),
        "remove" => Change::Remove(key()?),
        "children" => Change::Children {
            parent: get(v, "parent").and_then(key_of)?,
            items: decode_items(get(v, "items")),
        },
        "expand" => Change::Expand {
            key: key()?,
            expanded: get(v, "expanded").and_then(Value::as_bool).unwrap_or(true),
        },
        "reveal" => Change::Reveal(key()?),
        "set_text" => Change::SetText(get(v, "text")?.as_str()?.to_string()),
        "append" => Change::Append(get(v, "text")?.as_str()?.to_string()),
        _ => return None,
    })
}

/// `item`, given again, with the expansion and loaded children its node had
/// before (in `old`, nodes taken out of the tree), unless it brings its own
/// children or can't have any now.
fn keep_state(old: &mut HashMap<String, Node>, mut item: Item) -> Item {
    if let Some(o) = old.get(&item.key)
        && item.children.is_none()
        && item.has_children
    {
        item.expanded |= o.expanded;
        item.children = rebuild_children(old, o);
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
    /// An item to scroll to and select, set by [`Change::Reveal`].
    pub reveal: Option<String>,
}

/// What the GUI should do after a change: ask Lua for children it needs.
#[derive(Debug, Default, PartialEq)]
pub struct Effects {
    pub load: Vec<String>,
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
    /// its key. A key already present elsewhere is moved.
    fn insert(&mut self, item: Item, parent: Option<&str>, effects: &mut Effects) -> String {
        let key = item.key.clone();
        if self.nodes.contains_key(&key) {
            self.remove_subtree(&key);
        }
        let mut item = item;
        let given = item.children.take();
        let mut node = Node {
            expanded: item.expanded,
            item,
            parent: parent.map(str::to_string),
            children: None,
            loading: false,
        };
        if let Some(given) = given {
            let keys = given
                .into_iter()
                .map(|c| self.insert(c, Some(&key), effects))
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
        let Some(node) = self.nodes.get(key) else {
            return;
        };
        match node.parent.clone() {
            Some(parent) => {
                if let Some(c) = self
                    .nodes
                    .get_mut(&parent)
                    .and_then(|p| p.children.as_mut())
                {
                    c.retain(|k| k != key);
                }
            }
            None => self.roots.retain(|k| k != key),
        }
        self.drop_nodes(key);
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
            for child in node.children.unwrap_or_default() {
                self.drop_nodes(&child);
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
                let mut old = std::mem::take(&mut self.nodes);
                self.roots.clear();
                for item in items {
                    let item = keep_state(&mut old, item);
                    let k = self.insert(item, None, &mut effects);
                    self.roots.push(k);
                }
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
                for key in removed {
                    self.drop_nodes(&key);
                }
                let mut keys = Vec::new();
                for item in items {
                    keys.push(self.insert(item, parent.as_deref(), &mut effects));
                }
                if let Some(list) = self.children_mut(parent.as_deref()) {
                    let at = at.min(list.len());
                    list.splice(at..at, keys);
                }
                self.rows_dirty = true;
            }
            Change::Update(item) => {
                if let Some(node) = self.nodes.get_mut(&item.key) {
                    let had = node.item.has_children;
                    node.item = Item {
                        children: None,
                        ..item
                    };
                    if had != node.item.has_children {
                        self.rows_dirty = true;
                    }
                }
            }
            Change::Remove(key) => {
                self.remove_subtree(&key);
                self.rows_dirty = true;
            }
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
                    .map(|item| {
                        let item = keep_state(&mut old, item);
                        self.insert(item, Some(&parent), &mut effects)
                    })
                    .collect();
                if let Some(node) = self.nodes.get_mut(&parent) {
                    node.item.has_children = !keys.is_empty() || node.item.has_children;
                    node.children = Some(keys);
                }
                self.rows_dirty = true;
            }
            Change::Expand { key, expanded } => {
                return self.set_expanded(&key, expanded);
            }
            Change::Reveal(key) => {
                // Expand the way down to it.
                let mut at = self.parent(&key).map(str::to_string);
                while let Some(p) = at {
                    if let Some(node) = self.nodes.get_mut(&p) {
                        node.expanded = true;
                    }
                    at = self.parent(&p).map(str::to_string);
                }
                self.reveal = Some(key);
                self.rows_dirty = true;
            }
            Change::SetText(_) | Change::Append(_) => {}
        }
        effects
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

    /// The row index of a key, if visible.
    pub fn row_of(&mut self, key: &str) -> Option<usize> {
        self.rows().iter().position(|r| r.key == key)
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
}

impl Models {
    /// Apply an op. Returns the keys whose children the GUI should ask for.
    pub fn apply(&mut self, op: ModelOp) -> Vec<String> {
        if op.drop {
            self.trees.remove(&op.model);
            self.texts.remove(&op.model);
            return Vec::new();
        }
        let mut load = Vec::new();
        for change in op.changes {
            match change {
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
                change => {
                    let effects = self.trees.entry(op.model).or_default().apply(change);
                    load.extend(effects.load);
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
        m.apply(Change::Update(Item {
            desc: vec![Span::plain("changed")],
            ..item("y")
        }));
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
        m.apply(Change::Reveal("a/b/c".into()));
        assert_eq!(keys(&mut m), ["a", "  a/b", "    a/b/c"]);
        assert_eq!(m.reveal.as_deref(), Some("a/b/c"));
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
        m.apply(Change::Update(one));
        assert_eq!(m.rows().len(), 100_000);
        let took = start.elapsed();
        // Generous for a debug build on a slow machine; release is ~20x faster.
        assert!(took.as_millis() < 1500, "took {took:?}");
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
        assert_eq!(models.trees[&3].len(), 1);
    }
}
