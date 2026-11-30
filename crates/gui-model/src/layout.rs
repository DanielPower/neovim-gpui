//! Where things go around the editor: the three docks, which widgets each
//! holds and in what order, which one is showing, dock sizes, and the order
//! of status bar items.
//!
//! Plugins say where a widget goes by default; the user can move it, and that
//! choice is saved and wins over the default. A `layout` table in
//! `g:neovim_gpui` wins over both (see [`Layout::apply_config`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// A dock: the left and right side bars and the bottom panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
    Bottom,
}

impl Side {
    pub const ALL: [Side; 3] = [Side::Left, Side::Right, Side::Bottom];

    pub fn parse(s: &str) -> Option<Side> {
        match s {
            "left" => Some(Side::Left),
            "right" => Some(Side::Right),
            "bottom" => Some(Side::Bottom),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
            Side::Bottom => "bottom",
        }
    }

    fn index(self) -> usize {
        match self {
            Side::Left => 0,
            Side::Right => 1,
            Side::Bottom => 2,
        }
    }

    /// The default width (side bars) or height (bottom panel), in pixels.
    pub fn default_size(self) -> f32 {
        match self {
            Side::Left | Side::Right => 260.,
            Side::Bottom => 220.,
        }
    }
}

/// Which bar a status item goes in: the status bar along the bottom, or
/// the title bar along the top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Bar {
    Bottom,
    Top,
}

impl Bar {
    pub fn parse(s: &str) -> Option<Bar> {
        match s {
            "bottom" | "status" => Some(Bar::Bottom),
            "top" | "title" => Some(Bar::Top),
            _ => None,
        }
    }
}

/// Where a status item sits: one of the three zones (left, centre, right)
/// of one of the two bars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Left,
    Center,
    Right,
    TopLeft,
    TopCenter,
    TopRight,
}

impl Align {
    pub const ALL: [Align; 6] = [
        Align::Left,
        Align::Center,
        Align::Right,
        Align::TopLeft,
        Align::TopCenter,
        Align::TopRight,
    ];

    /// A zone by name (`left`, `center`, `right`) in `bar`.
    pub fn parse_in(s: &str, bar: Bar) -> Option<Align> {
        let zone = match s {
            "left" => 0,
            "center" | "centre" => 1,
            "right" => 2,
            _ => return None,
        };
        Some(Align::ALL[zone + if bar == Bar::Top { 3 } else { 0 }])
    }

    /// A zone of the status bar by name.
    pub fn parse(s: &str) -> Option<Align> {
        Align::parse_in(s, Bar::Bottom)
    }

    /// The zones of one bar, left to right.
    pub fn of(bar: Bar) -> [Align; 3] {
        match bar {
            Bar::Bottom => [Align::Left, Align::Center, Align::Right],
            Bar::Top => [Align::TopLeft, Align::TopCenter, Align::TopRight],
        }
    }

    pub fn bar(self) -> Bar {
        match self {
            Align::Left | Align::Center | Align::Right => Bar::Bottom,
            _ => Bar::Top,
        }
    }

    /// Whether items in this zone are ordered from its right edge (lower
    /// priority further right), as on the right of a bar.
    fn orders_from_right(self) -> bool {
        matches!(self, Align::Right | Align::TopRight)
    }
}

/// The smallest a dock can be dragged to, in pixels.
pub const MIN_DOCK_SIZE: f32 = 120.;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockState {
    /// Whether the user wants it showing. A dock with no widgets stays hidden
    /// unless it was opened on purpose this session (see [`Layout::visible`]).
    pub open: bool,
    /// Width for the side bars, height for the bottom panel, in pixels.
    pub size: f32,
    /// Widget ids in tab order. Ids of widgets that aren't loaded right now
    /// are kept, so a widget comes back where the user put it.
    pub widgets: Vec<String>,
    /// The widget whose tab is selected.
    pub active: Option<String>,
}

impl DockState {
    fn new(side: Side) -> Self {
        DockState {
            open: side == Side::Left,
            size: side.default_size(),
            widgets: Vec::new(),
            active: None,
        }
    }
}

impl Default for DockState {
    fn default() -> Self {
        DockState::new(Side::Left)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StatusOrder {
    pub left: Vec<String>,
    pub center: Vec<String>,
    pub right: Vec<String>,
    pub top_left: Vec<String>,
    pub top_center: Vec<String>,
    pub top_right: Vec<String>,
}

impl StatusOrder {
    fn list(&self, align: Align) -> &Vec<String> {
        match align {
            Align::Left => &self.left,
            Align::Center => &self.center,
            Align::Right => &self.right,
            Align::TopLeft => &self.top_left,
            Align::TopCenter => &self.top_center,
            Align::TopRight => &self.top_right,
        }
    }

    fn list_mut(&mut self, align: Align) -> &mut Vec<String> {
        match align {
            Align::Left => &mut self.left,
            Align::Center => &mut self.center,
            Align::Right => &mut self.right,
            Align::TopLeft => &mut self.top_left,
            Align::TopCenter => &mut self.top_center,
            Align::TopRight => &mut self.top_right,
        }
    }
}

/// What's saved between sessions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub left: DockState,
    pub right: DockState,
    pub bottom: DockState,
    pub status: StatusOrder,
    /// Ratios the user dragged `gui.split` dividers to, by widget and
    /// split id ([`split_key`]).
    pub splits: HashMap<String, f32>,
}

/// The name a split's ratio is saved under.
pub fn split_key(widget: &str, id: &str) -> String {
    format!("{widget}/{id}")
}

/// Where a split's divider goes: `ratio` of `total` (the space for both
/// panes), kept so each pane is at least `min_size` when there's room for
/// that. Returns the ratio to use.
pub fn clamp_split(ratio: f32, total: f32, min_size: f32) -> f32 {
    if total <= 0. {
        return ratio.clamp(0., 1.);
    }
    let min = (min_size / total).min(0.5);
    ratio.clamp(min, 1. - min)
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            left: DockState::new(Side::Left),
            right: DockState::new(Side::Right),
            bottom: DockState::new(Side::Bottom),
            status: StatusOrder::default(),
            splits: HashMap::new(),
        }
    }
}

/// A widget a plugin has registered: where it would like to go.
#[derive(Debug, Clone, PartialEq)]
pub struct WidgetDefaults {
    pub side: Side,
    pub order: i64,
}

/// A status item a plugin has registered.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusDefaults {
    pub align: Align,
    pub priority: i64,
}

/// Placement pinned in `g:neovim_gpui.layout`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConfigLayout {
    pub docks: HashMap<Side, Vec<String>>,
    pub status: HashMap<Align, Vec<String>>,
}

impl ConfigLayout {
    /// Read `g:neovim_gpui.layout`, e.g.
    /// `{ left = { "files" }, status = { right = { "ruler" } },
    /// titlebar = { left = { "layouts" } } }`.
    pub fn from_value(value: &rmpv::Value) -> Self {
        let mut out = ConfigLayout::default();
        let strings = |v: &rmpv::Value| -> Vec<String> {
            v.as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        let Some(map) = value.as_map() else {
            return out;
        };
        for (k, v) in map {
            match k.as_str() {
                Some(name @ ("status" | "titlebar")) => {
                    let bar = if name == "status" {
                        Bar::Bottom
                    } else {
                        Bar::Top
                    };
                    for (k, v) in v.as_map().into_iter().flatten() {
                        if let Some(align) = k.as_str().and_then(|k| Align::parse_in(k, bar)) {
                            out.status.insert(align, strings(v));
                        }
                    }
                }
                Some(name) => {
                    if let Some(side) = Side::parse(name) {
                        out.docks.insert(side, strings(v));
                    }
                }
                None => {}
            }
        }
        out
    }
}

/// The live layout of one window.
#[derive(Debug, Clone, Default)]
pub struct Layout {
    pub saved: Saved,
    /// Registered widgets, by id.
    widgets: HashMap<String, WidgetDefaults>,
    status_items: HashMap<String, StatusDefaults>,
    config: ConfigLayout,
    /// Docks opened on purpose this session, which show even when empty so
    /// the user sees where widgets would go.
    shown_empty: [bool; 3],
}

impl Layout {
    pub fn new(saved: Saved) -> Self {
        Layout {
            saved,
            ..Default::default()
        }
    }

    pub fn dock(&self, side: Side) -> &DockState {
        match side {
            Side::Left => &self.saved.left,
            Side::Right => &self.saved.right,
            Side::Bottom => &self.saved.bottom,
        }
    }

    fn dock_mut(&mut self, side: Side) -> &mut DockState {
        match side {
            Side::Left => &mut self.saved.left,
            Side::Right => &mut self.saved.right,
            Side::Bottom => &mut self.saved.bottom,
        }
    }

    /// The loaded widgets in a dock, in tab order.
    pub fn widgets(&self, side: Side) -> Vec<&str> {
        self.dock(side)
            .widgets
            .iter()
            .filter(|id| self.widgets.contains_key(id.as_str()))
            .map(String::as_str)
            .collect()
    }

    /// The selected widget of a dock: its saved choice if loaded, else the first.
    pub fn active(&self, side: Side) -> Option<&str> {
        let loaded = self.widgets(side);
        match &self.dock(side).active {
            Some(id) if loaded.contains(&id.as_str()) => Some(id.as_str()),
            _ => loaded.first().copied(),
        }
    }

    /// Whether a dock takes up room: it's open and has something to show.
    pub fn visible(&self, side: Side) -> bool {
        let dock = self.dock(side);
        dock.open && (!self.widgets(side).is_empty() || self.shown_empty[side.index()])
    }

    /// Which dock a widget is in, if it's placed.
    pub fn side_of(&self, id: &str) -> Option<Side> {
        Side::ALL
            .into_iter()
            .find(|&side| self.dock(side).widgets.iter().any(|w| w == id))
    }

    pub fn is_registered(&self, id: &str) -> bool {
        self.widgets.contains_key(id)
    }

    /// Show or hide a dock. Returns whether it's now visible.
    pub fn toggle(&mut self, side: Side) -> bool {
        let visible = !self.visible(side);
        self.set_open(side, visible);
        visible
    }

    pub fn set_open(&mut self, side: Side, open: bool) {
        self.shown_empty[side.index()] = open;
        self.dock_mut(side).open = open;
    }

    pub fn set_size(&mut self, side: Side, size: f32) {
        self.dock_mut(side).size = size.max(MIN_DOCK_SIZE);
    }

    /// Select a widget's tab (and show its dock).
    pub fn activate(&mut self, id: &str) -> Option<Side> {
        let side = self.side_of(id)?;
        let dock = self.dock_mut(side);
        dock.active = Some(id.to_string());
        dock.open = true;
        Some(side)
    }

    /// A plugin registered (or re-registered) a widget.
    pub fn register_widget(&mut self, id: &str, defaults: WidgetDefaults) {
        self.widgets.insert(id.to_string(), defaults.clone());
        if let Some(side) = self.config_side(id) {
            // Pinned in the user's config: put it exactly there.
            self.place_from_config(side);
            return;
        }
        if self.side_of(id).is_some() {
            return; // The user (or an earlier session) placed it.
        }
        let order = defaults.order;
        let pinned = self.config.docks.get(&defaults.side).map_or(0, Vec::len);
        let pos = {
            let dock = self.dock(defaults.side);
            // After every loaded widget that sorts before or with it, so
            // plugins loading in any order end up in the same order.
            dock.widgets
                .iter()
                .rposition(|w| self.widgets.get(w).is_some_and(|d| d.order <= order))
                .map_or_else(
                    || {
                        dock.widgets
                            .iter()
                            .position(|w| self.widgets.contains_key(w) && w != id)
                            .unwrap_or(dock.widgets.len())
                    },
                    |i| i + 1,
                )
                // Pinned widgets lead their dock.
                .max(pinned.min(dock.widgets.len()))
        };
        self.dock_mut(defaults.side)
            .widgets
            .insert(pos, id.to_string());
    }

    pub fn unregister_widget(&mut self, id: &str) {
        self.widgets.remove(id);
    }

    /// The user dragged a widget's tab to `side`, before the tab at `index`
    /// (of that dock's loaded widgets; past the end appends).
    pub fn move_widget(&mut self, id: &str, side: Side, index: usize) {
        if !self.widgets.contains_key(id) {
            return;
        }
        let from = self.side_of(id);
        // Position among all ids (loaded or not) of the loaded widget at `index`.
        let target = self.widgets(side).get(index).map(|s| s.to_string());
        for s in Side::ALL {
            self.dock_mut(s).widgets.retain(|w| w != id);
        }
        let dock = self.dock_mut(side);
        let pos = target
            .and_then(|t| dock.widgets.iter().position(|w| *w == t))
            .unwrap_or(dock.widgets.len());
        dock.widgets.insert(pos, id.to_string());
        dock.active = Some(id.to_string());
        dock.open = true;
        if let Some(from) = from
            && from != side
            && self.dock(from).active.as_deref() == Some(id)
        {
            self.dock_mut(from).active = None;
        }
    }

    /// Register a status bar item.
    pub fn register_status(&mut self, id: &str, defaults: StatusDefaults) {
        self.status_items.insert(id.to_string(), defaults.clone());
        if self.config_align(id).is_some() {
            return;
        }
        if self.status_align_of(id).is_some() {
            return;
        }
        let priority = defaults.priority;
        let items = &self.status_items;
        let list = self.saved.status.list(defaults.align);
        // Lower priority sits further out: leftmost on the left, rightmost on
        // the right. Lists run left to right.
        let pos = if defaults.align.orders_from_right() {
            list.iter()
                .position(|w| items.get(w).is_some_and(|d| d.priority < priority))
                .unwrap_or(list.len())
        } else {
            list.iter()
                .position(|w| items.get(w).is_some_and(|d| d.priority > priority))
                .unwrap_or(list.len())
        };
        self.saved
            .status
            .list_mut(defaults.align)
            .insert(pos, id.to_string());
    }

    pub fn unregister_status(&mut self, id: &str) {
        self.status_items.remove(id);
    }

    fn status_align_of(&self, id: &str) -> Option<Align> {
        Align::ALL
            .into_iter()
            .find(|&a| self.saved.status.list(a).iter().any(|w| w == id))
    }

    /// Loaded status items in one zone of a bar, left to right.
    pub fn status(&self, align: Align) -> Vec<&str> {
        if let Some(pinned) = self.config.status.get(&align) {
            let mut out: Vec<&str> = pinned
                .iter()
                .filter(|id| self.status_items.contains_key(id.as_str()))
                .map(String::as_str)
                .collect();
            // Items the config doesn't mention keep their usual place, after.
            for id in self.saved.status.list(align) {
                if self.status_items.contains_key(id) && self.config_align(id).is_none() {
                    out.push(id);
                }
            }
            return out;
        }
        self.saved
            .status
            .list(align)
            .iter()
            .filter(|id| {
                self.status_items.contains_key(id.as_str())
                    && self.config_align(id).is_none_or(|a| a == align)
            })
            .map(String::as_str)
            .collect()
    }

    /// The user dragged a status item to `align`, before the loaded item at
    /// `index` there.
    pub fn move_status(&mut self, id: &str, align: Align, index: usize) {
        if !self.status_items.contains_key(id) {
            return;
        }
        let target = self.status(align).get(index).map(|s| s.to_string());
        for a in Align::ALL {
            self.saved.status.list_mut(a).retain(|w| w != id);
        }
        // Dragging overrides a config pin for this session.
        for list in self.config.status.values_mut() {
            list.retain(|w| w != id);
        }
        let list = self.saved.status.list_mut(align);
        let pos = target
            .and_then(|t| list.iter().position(|w| *w == t))
            .unwrap_or(list.len());
        list.insert(pos, id.to_string());
    }

    /// Apply `g:neovim_gpui.layout`. Pinned widgets go to their dock in the
    /// given order, ahead of the dock's other widgets.
    pub fn apply_config(&mut self, config: ConfigLayout) {
        self.config = config;
        for side in Side::ALL {
            self.place_from_config(side);
        }
    }

    fn config_side(&self, id: &str) -> Option<Side> {
        Side::ALL.into_iter().find(|side| {
            self.config
                .docks
                .get(side)
                .is_some_and(|l| l.iter().any(|w| w == id))
        })
    }

    fn config_align(&self, id: &str) -> Option<Align> {
        Align::ALL.into_iter().find(|a| {
            self.config
                .status
                .get(a)
                .is_some_and(|l| l.iter().any(|w| w == id))
        })
    }

    fn place_from_config(&mut self, side: Side) {
        let Some(pinned) = self.config.docks.get(&side).cloned() else {
            return;
        };
        for s in Side::ALL {
            self.dock_mut(s).widgets.retain(|w| !pinned.contains(w));
        }
        let dock = self.dock_mut(side);
        let rest = std::mem::take(&mut dock.widgets);
        dock.widgets = pinned;
        dock.widgets.extend(rest);
    }
}

/// Where the layout is saved: `$NVIM_GPUI_STATE_DIR`, else
/// `$XDG_STATE_HOME/neovim-gpui`, else `~/.local/state/neovim-gpui` (the
/// same place Neovim keeps its own state on every platform).
pub fn state_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("NVIM_GPUI_STATE_DIR") {
        return Some(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir).join("neovim-gpui"));
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".local/state/neovim-gpui"))
}

pub fn layout_file() -> Option<PathBuf> {
    state_dir().map(|d| d.join("layout.json"))
}

impl Saved {
    /// Read a saved layout; a missing or unreadable file gives the defaults.
    pub fn load(path: &Path) -> Saved {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|err| {
                log::warn!("ignoring {}: {err}", path.display());
                Saved::default()
            }),
            Err(_) => Saved::default(),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        // Write then rename, so another window reading it never sees half.
        let tmp = path.with_extension(format!("json.{}", std::process::id()));
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(side: Side, order: i64) -> WidgetDefaults {
        WidgetDefaults { side, order }
    }

    #[test]
    fn split_ratios_are_saved_and_old_files_still_load() {
        let dir = std::env::temp_dir().join(format!("gpui-split-{}", std::process::id()));
        let path = dir.join("layout.json");
        let mut saved = Saved::default();
        saved.splits.insert(split_key("vcs", "main"), 0.3);
        saved.save(&path).unwrap();
        assert_eq!(Saved::load(&path).splits[&split_key("vcs", "main")], 0.3);
        // A file from before splits were saved.
        std::fs::write(&path, r#"{"left":{"open":true,"size":300}}"#).unwrap();
        let old = Saved::load(&path);
        assert!(old.splits.is_empty());
        assert_eq!(old.left.size, 300.);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn split_ratios_keep_both_panes_usable() {
        // 1000px: each pane at least 120px.
        assert_eq!(clamp_split(0.5, 1000., 120.), 0.5);
        assert_eq!(clamp_split(0.01, 1000., 120.), 0.12);
        assert_eq!(clamp_split(0.99, 1000., 120.), 0.88);
        // Too small for two minimum panes: they share it.
        assert_eq!(clamp_split(0.1, 200., 120.), 0.5);
        assert_eq!(clamp_split(0.3, 0., 120.), 0.3);
    }

    #[test]
    fn widgets_go_to_their_default_dock_in_order() {
        let mut l = Layout::default();
        l.register_widget("git", w(Side::Left, 20));
        l.register_widget("files", w(Side::Left, 10));
        l.register_widget("outline", w(Side::Left, 30));
        l.register_widget("agent", w(Side::Right, 10));
        assert_eq!(l.widgets(Side::Left), ["files", "git", "outline"]);
        assert_eq!(l.widgets(Side::Right), ["agent"]);
        assert_eq!(l.active(Side::Left), Some("files"));
    }

    #[test]
    fn a_moved_widget_stays_moved_across_sessions() {
        let mut l = Layout::default();
        l.register_widget("files", w(Side::Left, 10));
        l.register_widget("git", w(Side::Left, 20));
        l.move_widget("git", Side::Right, 0);
        assert_eq!(l.widgets(Side::Left), ["files"]);
        assert_eq!(l.widgets(Side::Right), ["git"]);
        assert_eq!(l.active(Side::Right), Some("git"));

        let json = serde_json::to_string(&l.saved).unwrap();
        let mut next = Layout::new(serde_json::from_str(&json).unwrap());
        // Registered in the other order, with the plugin's default unchanged.
        next.register_widget("git", w(Side::Left, 20));
        next.register_widget("files", w(Side::Left, 10));
        assert_eq!(next.widgets(Side::Right), ["git"]);
        assert_eq!(next.widgets(Side::Left), ["files"]);
    }

    #[test]
    fn unloaded_widgets_keep_their_place() {
        let mut l = Layout::default();
        l.register_widget("a", w(Side::Left, 1));
        l.register_widget("b", w(Side::Left, 2));
        l.register_widget("c", w(Side::Left, 3));
        l.move_widget("c", Side::Left, 0);
        assert_eq!(l.widgets(Side::Left), ["c", "a", "b"]);
        let mut next = Layout::new(l.saved.clone());
        next.register_widget("a", w(Side::Left, 1));
        next.register_widget("b", w(Side::Left, 2));
        assert_eq!(next.widgets(Side::Left), ["a", "b"]);
        next.register_widget("c", w(Side::Left, 3));
        assert_eq!(next.widgets(Side::Left), ["c", "a", "b"]);
    }

    #[test]
    fn moving_within_a_dock_reorders() {
        let mut l = Layout::default();
        for (i, id) in ["a", "b", "c", "d"].iter().enumerate() {
            l.register_widget(id, w(Side::Bottom, i as i64));
        }
        l.move_widget("a", Side::Bottom, 3);
        assert_eq!(l.widgets(Side::Bottom), ["b", "c", "a", "d"]);
        l.move_widget("d", Side::Bottom, 0);
        assert_eq!(l.widgets(Side::Bottom), ["d", "b", "c", "a"]);
        l.move_widget("b", Side::Bottom, 99);
        assert_eq!(l.widgets(Side::Bottom), ["d", "c", "a", "b"]);
    }

    #[test]
    fn moving_the_active_widget_away_selects_another() {
        let mut l = Layout::default();
        l.register_widget("a", w(Side::Left, 1));
        l.register_widget("b", w(Side::Left, 2));
        l.activate("b");
        l.move_widget("b", Side::Bottom, 0);
        assert_eq!(l.active(Side::Left), Some("a"));
        assert!(l.visible(Side::Bottom));
    }

    #[test]
    fn moving_the_last_widget_out_hides_the_dock() {
        let mut l = Layout::default();
        l.register_widget("a", w(Side::Left, 1));
        assert!(l.visible(Side::Left));
        l.move_widget("a", Side::Right, 0);
        assert!(!l.visible(Side::Left));
        assert!(l.visible(Side::Right));
    }

    #[test]
    fn empty_docks_show_only_when_toggled() {
        let mut l = Layout::default();
        assert!(!l.visible(Side::Left), "open by default, but empty");
        assert!(l.toggle(Side::Bottom));
        assert!(l.visible(Side::Bottom));
        assert!(!l.toggle(Side::Bottom));
        assert!(!l.visible(Side::Bottom));
    }

    #[test]
    fn toggle_hides_and_shows_a_dock_with_widgets() {
        let mut l = Layout::default();
        l.register_widget("a", w(Side::Left, 1));
        assert!(l.visible(Side::Left));
        assert!(!l.toggle(Side::Left));
        assert!(!l.visible(Side::Left));
        assert!(l.toggle(Side::Left));
    }

    #[test]
    fn config_pins_win_over_saved_and_defaults() {
        let mut saved = Saved::default();
        saved.right.widgets = vec!["files".into()];
        let mut l = Layout::new(saved);
        l.apply_config(ConfigLayout {
            docks: [(Side::Bottom, vec!["files".to_string(), "git".to_string()])].into(),
            ..Default::default()
        });
        l.register_widget("git", w(Side::Left, 1));
        l.register_widget("files", w(Side::Left, 2));
        l.register_widget("other", w(Side::Bottom, 0));
        assert_eq!(l.widgets(Side::Bottom), ["files", "git", "other"]);
        assert!(l.widgets(Side::Right).is_empty());
        assert!(l.widgets(Side::Left).is_empty());
    }

    #[test]
    fn config_layout_parses_from_lua_table() {
        use rmpv::Value;
        let v = Value::Map(vec![
            (
                "left".into(),
                Value::Array(vec!["files".into(), "git".into()]),
            ),
            (
                "status".into(),
                Value::Map(vec![("right".into(), Value::Array(vec!["ruler".into()]))]),
            ),
            ("nonsense".into(), Value::from(3)),
        ]);
        let c = ConfigLayout::from_value(&v);
        assert_eq!(c.docks[&Side::Left], ["files", "git"]);
        assert_eq!(c.status[&Align::Right], ["ruler"]);
    }

    #[test]
    fn config_places_items_in_the_title_bar() {
        use rmpv::Value;
        let zone = |k: &str, ids: &[&str]| {
            (
                Value::from(k),
                Value::Array(ids.iter().map(|&i| i.into()).collect()),
            )
        };
        let v = Value::Map(vec![
            (
                "status".into(),
                Value::Map(vec![zone("center", &["branch"])]),
            ),
            (
                "titlebar".into(),
                Value::Map(vec![zone("left", &["layouts"]), zone("right", &["ruler"])]),
            ),
        ]);
        let c = ConfigLayout::from_value(&v);
        assert_eq!(c.status[&Align::Center], ["branch"]);
        assert_eq!(c.status[&Align::TopLeft], ["layouts"]);
        let mut l = Layout::default();
        let s = |align, priority| StatusDefaults { align, priority };
        l.register_status("branch", s(Align::Left, 1));
        l.register_status("layouts", s(Align::Left, 2));
        l.register_status("ruler", s(Align::Right, 1));
        l.apply_config(c);
        assert_eq!(l.status(Align::Center), ["branch"]);
        assert_eq!(l.status(Align::TopLeft), ["layouts"]);
        assert_eq!(l.status(Align::TopRight), ["ruler"]);
        assert!(l.status(Align::Left).is_empty());
        assert!(l.status(Align::Right).is_empty());
        // Dragging still works across bars.
        l.move_status("ruler", Align::Right, 0);
        assert_eq!(l.status(Align::Right), ["ruler"]);
        assert!(l.status(Align::TopRight).is_empty());
    }

    #[test]
    fn title_bar_right_zone_orders_from_its_edge() {
        let mut l = Layout::default();
        let s = |align, priority| StatusDefaults { align, priority };
        l.register_status("a", s(Align::TopRight, 10));
        l.register_status("b", s(Align::TopRight, 20));
        l.register_status("c", s(Align::TopCenter, 20));
        l.register_status("d", s(Align::TopCenter, 10));
        assert_eq!(l.status(Align::TopRight), ["b", "a"]);
        assert_eq!(l.status(Align::TopCenter), ["d", "c"]);
    }

    #[test]
    fn status_items_order_by_priority_from_the_edges() {
        let mut l = Layout::default();
        let s = |align, priority| StatusDefaults { align, priority };
        l.register_status("branch", s(Align::Left, 20));
        l.register_status("mode", s(Align::Left, 10));
        l.register_status("diag", s(Align::Left, 30));
        l.register_status("ruler", s(Align::Right, 10));
        l.register_status("showcmd", s(Align::Right, 30));
        l.register_status("search", s(Align::Right, 20));
        assert_eq!(l.status(Align::Left), ["mode", "branch", "diag"]);
        // Lowest priority rightmost.
        assert_eq!(l.status(Align::Right), ["showcmd", "search", "ruler"]);
    }

    #[test]
    fn status_items_reorder_and_switch_halves() {
        let mut l = Layout::default();
        let s = |align, priority| StatusDefaults { align, priority };
        l.register_status("a", s(Align::Left, 1));
        l.register_status("b", s(Align::Left, 2));
        l.register_status("c", s(Align::Right, 1));
        l.move_status("a", Align::Left, 2);
        assert_eq!(l.status(Align::Left), ["b", "a"]);
        l.move_status("c", Align::Left, 0);
        assert_eq!(l.status(Align::Left), ["c", "b", "a"]);
        assert!(l.status(Align::Right).is_empty());
        let mut next = Layout::new(l.saved.clone());
        next.register_status("c", s(Align::Right, 1));
        next.register_status("a", s(Align::Left, 1));
        next.register_status("b", s(Align::Left, 2));
        assert_eq!(next.status(Align::Left), ["c", "b", "a"]);
    }

    #[test]
    fn config_pins_status_items() {
        let mut l = Layout::default();
        l.apply_config(ConfigLayout {
            status: [(Align::Right, vec!["mode".to_string()])].into(),
            ..Default::default()
        });
        let s = |align, priority| StatusDefaults { align, priority };
        l.register_status("mode", s(Align::Left, 1));
        l.register_status("ruler", s(Align::Right, 1));
        assert!(l.status(Align::Left).is_empty());
        assert_eq!(l.status(Align::Right), ["mode", "ruler"]);
    }

    #[test]
    fn sizes_have_a_floor() {
        let mut l = Layout::default();
        l.set_size(Side::Left, 10.);
        assert_eq!(l.dock(Side::Left).size, MIN_DOCK_SIZE);
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = std::env::temp_dir().join(format!("gui-model-test-{}", std::process::id()));
        let path = dir.join("layout.json");
        let mut l = Layout::default();
        l.register_widget("a", w(Side::Right, 1));
        l.set_size(Side::Right, 333.);
        l.saved.save(&path).unwrap();
        assert_eq!(Saved::load(&path), l.saved);
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(Saved::load(&path), Saved::default());
        // Older files with fields missing still load.
        std::fs::write(&path, r#"{"left": {"size": 300}}"#).unwrap();
        let loaded = Saved::load(&path);
        assert_eq!(loaded.left.size, 300.);
        assert_eq!(loaded.bottom, DockState::new(Side::Bottom));
        std::fs::remove_dir_all(dir).ok();
    }
}
