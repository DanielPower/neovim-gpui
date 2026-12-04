//! Where things go around the editor: which widgets each of the three docks
//! holds and which status items each zone of the two bars holds, as the
//! user's Lua layout says (see [`Composition`]), plus what's remembered
//! about the docks (open, size, selected tab) for each layout.
//!
//! Nothing shows that the layout doesn't list.

use std::collections::{HashMap, HashSet};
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

    /// Its place in arrays of the three docks: left, right, bottom.
    pub fn index(self) -> usize {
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
}

impl Align {
    fn index(self) -> usize {
        Align::ALL.iter().position(|&a| a == self).unwrap_or(0)
    }
}

/// The smallest a dock can be dragged to, in pixels.
pub const MIN_DOCK_SIZE: f32 = 120.;

/// What's remembered about a dock: whether it's open, its size and the
/// selected tab. Which widgets it holds comes from the user's layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockState {
    /// Whether the user wants it showing. A dock with no widgets is hidden
    /// whatever this says (see [`Layout::visible`]).
    pub open: bool,
    /// Width for the side bars, height for the bottom panel, in pixels.
    pub size: f32,
    /// The widget whose tab is selected.
    pub active: Option<String>,
}

impl DockState {
    /// Open: a dock the user's layout puts widgets in is meant to be seen.
    fn new(side: Side) -> Self {
        DockState {
            open: true,
            size: side.default_size(),
            active: None,
        }
    }
}

impl Default for DockState {
    fn default() -> Self {
        DockState::new(Side::Left)
    }
}

/// The three docks' state for one layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Docks {
    pub left: DockState,
    pub right: DockState,
    pub bottom: DockState,
}

impl Default for Docks {
    fn default() -> Self {
        Docks {
            left: DockState::new(Side::Left),
            right: DockState::new(Side::Right),
            bottom: DockState::new(Side::Bottom),
        }
    }
}

impl Docks {
    fn get(&self, side: Side) -> &DockState {
        match side {
            Side::Left => &self.left,
            Side::Right => &self.right,
            Side::Bottom => &self.bottom,
        }
    }

    fn get_mut(&mut self, side: Side) -> &mut DockState {
        match side {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
            Side::Bottom => &mut self.bottom,
        }
    }
}

/// What's saved between sessions: the docks' state for each layout the
/// user has used (by its name, see [`Composition::name`]), and split ratios.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub layouts: HashMap<String, Docks>,
    /// Ratios the user dragged `gui.split` dividers to, by widget and
    /// split id ([`split_key`]).
    pub splits: HashMap<String, f32>,
    /// Widths in pixels the user dragged table columns to, by widget,
    /// table and column ([`column_key`]).
    pub columns: HashMap<String, f32>,
}

/// The name a table column's width is saved under.
pub fn column_key(widget: &str, table: &str, column: &str) -> String {
    format!("{widget}/{table}/{column}")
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

/// What the user's layout (`require("neovim_gpui").layout(...)`) puts
/// where: widget ids for each dock, status item ids for each zone of the
/// two bars, in order. Nothing else shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Composition {
    /// The layout's name (its module), which its docks' sizes are saved
    /// under; empty for a layout given as a table.
    pub name: String,
    pub docks: [Vec<String>; 3],
    pub status: [Vec<String>; 6],
}

impl Composition {
    /// What shows when the user has no layout: only Neovim's tab pages (the
    /// `tabpages` item, at the left of the title bar), so a second tab page
    /// is never hidden. Any layout of the user's replaces it entirely.
    pub fn builtin() -> Self {
        let mut out = Composition::default();
        out.status[Align::TopLeft.index()] = vec!["tabpages".to_string()];
        out
    }

    /// Read a `layout` op, e.g. `{ name = "me.layout", left = { "files" },
    /// status = { right = { "ruler" } }, titlebar = { left = { "project" } } }`.
    pub fn from_value(value: &rmpv::Value) -> Self {
        let mut out = Composition::default();
        let strings = |v: &rmpv::Value| -> Vec<String> {
            let mut ids: Vec<String> = Vec::new();
            for id in v
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s.as_str())
            {
                // A widget twice in one dock would be two tabs for one thing.
                if !ids.iter().any(|i| i == id) {
                    ids.push(id.to_string());
                }
            }
            ids
        };
        let Some(map) = value.as_map() else {
            return out;
        };
        for (k, v) in map {
            match k.as_str() {
                Some("name") => out.name = v.as_str().unwrap_or_default().to_string(),
                Some(name @ ("status" | "titlebar")) => {
                    let bar = if name == "status" {
                        Bar::Bottom
                    } else {
                        Bar::Top
                    };
                    for (k, v) in v.as_map().into_iter().flatten() {
                        if let Some(align) = k.as_str().and_then(|k| Align::parse_in(k, bar)) {
                            out.status[align.index()] = strings(v);
                        }
                    }
                }
                Some(name) => {
                    if let Some(side) = Side::parse(name) {
                        out.docks[side.index()] = strings(v);
                    }
                }
                None => {}
            }
        }
        out
    }
}

/// What [`Layout::fit`] is asked: width, height, the editor's minimum
/// (width, height), and the splitter.
type FitArgs = (f32, f32, (f32, f32), f32);

/// The live layout of one window.
#[derive(Debug, Clone, Default)]
pub struct Layout {
    pub saved: Saved,
    composition: Composition,
    /// Registered widgets and status items (the built-in items too).
    widgets: HashSet<String>,
    status_items: HashSet<String>,
    /// The side docks in the order they were last opened, latest last. When
    /// the window is too small for both, the one opened longest ago is left
    /// out.
    opened: Vec<Side>,
    /// What the last [`Layout::fit`] was asked: the window it fitted.
    fitted_to: std::cell::Cell<Option<FitArgs>>,
}

impl Layout {
    pub fn new(saved: Saved) -> Self {
        let mut l = Layout {
            saved,
            composition: Composition::builtin(),
            ..Default::default()
        };
        l.saved.layouts.entry(String::new()).or_default();
        l
    }

    fn docks(&self) -> &Docks {
        self.saved
            .layouts
            .get(&self.composition.name)
            .expect("the current layout has saved state")
    }

    pub fn dock(&self, side: Side) -> &DockState {
        self.docks().get(side)
    }

    fn dock_mut(&mut self, side: Side) -> &mut DockState {
        self.saved
            .layouts
            .entry(self.composition.name.clone())
            .or_default()
            .get_mut(side)
    }

    /// Use the user's layout (again, after they changed it, or another one).
    pub fn set_composition(&mut self, composition: Composition) {
        self.saved
            .layouts
            .entry(composition.name.clone())
            .or_default();
        self.composition = composition;
    }

    /// The loaded widgets in a dock, in tab order.
    pub fn widgets(&self, side: Side) -> Vec<&str> {
        self.composition.docks[side.index()]
            .iter()
            .filter(|id| self.widgets.contains(id.as_str()))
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

    /// Whether a dock has anything in it. One without is left out of the
    /// app entirely: it can't be opened, and has no toggle.
    pub fn has_widgets(&self, side: Side) -> bool {
        !self.widgets(side).is_empty()
    }

    /// Whether a dock takes up room: it's open and has something to show.
    pub fn visible(&self, side: Side) -> bool {
        self.dock(side).open && self.has_widgets(side)
    }

    /// Whether a dock is drawn: visible, and with room for it in the window
    /// it was last fitted to (see [`Layout::fit`]). Before any fit, a
    /// visible dock counts as drawn.
    pub fn drawn(&self, side: Side) -> bool {
        self.visible(side)
            && self
                .fitted_to
                .get()
                .is_none_or(|(w, h, min, sp)| self.fit(w, h, min, sp)[side.index()].is_some())
    }

    /// Whether the status bar along the bottom has anything in it. Without,
    /// it's hidden. (The title bar always shows: it has the window's
    /// controls.)
    pub fn has_status_bar(&self) -> bool {
        Align::of(Bar::Bottom)
            .into_iter()
            .any(|a| !self.composition.status[a.index()].is_empty())
    }

    /// How big each visible dock is drawn in an area `width` × `height` (the
    /// window above the status bar), so the editor keeps at least
    /// `editor_min` (width, height) and nothing runs off the edge. `None` is
    /// a dock that isn't drawn: closed, or no room for it even at
    /// [`MIN_DOCK_SIZE`]. Side bars that don't fit at their sizes shrink in
    /// proportion down to the floor; then the one opened longest ago goes.
    /// The saved sizes and open states are left alone, so the docks come
    /// back as they were when the window grows. `splitter` is the room each
    /// drawn dock's edge takes.
    pub fn fit(
        &self,
        width: f32,
        height: f32,
        editor_min: (f32, f32),
        splitter: f32,
    ) -> [Option<f32>; 3] {
        self.fitted_to
            .set(Some((width, height, editor_min, splitter)));
        let mut out = [None; 3];
        // Latest opened first, so the one opened longest ago goes first.
        // Until either is opened in this window, the left one stays.
        let rank = |side: Side| {
            self.opened
                .iter()
                .position(|&s| s == side)
                .map_or(-(side.index() as isize), |i| i as isize + 1)
        };
        let mut sides: Vec<Side> = [Side::Left, Side::Right]
            .into_iter()
            .filter(|&s| self.visible(s))
            .collect();
        sides.sort_by_key(|&s| std::cmp::Reverse(rank(s)));
        loop {
            let room = width - editor_min.0 - splitter * sides.len() as f32;
            let floor = MIN_DOCK_SIZE * sides.len() as f32;
            if room >= floor {
                let want: Vec<f32> = sides
                    .iter()
                    .map(|&s| self.dock(s).size.max(MIN_DOCK_SIZE))
                    .collect();
                let total: f32 = want.iter().sum();
                // Shrink only the part above the floor, so each keeps its
                // share without going under it.
                let scale = if total <= room {
                    1.
                } else {
                    (room - floor) / (total - floor)
                };
                for (&side, size) in sides.iter().zip(want) {
                    let fitted = MIN_DOCK_SIZE + (size - MIN_DOCK_SIZE) * scale;
                    out[side.index()] = Some(fitted.floor());
                }
                break;
            }
            if sides.pop().is_none() {
                break;
            }
        }
        if self.visible(Side::Bottom) {
            let room = height - editor_min.1 - splitter;
            let size = self.dock(Side::Bottom).size.max(MIN_DOCK_SIZE);
            if room >= MIN_DOCK_SIZE {
                out[Side::Bottom.index()] = Some(size.min(room).floor());
            }
        }
        out
    }

    /// The first dock the layout puts a widget in.
    pub fn side_of(&self, id: &str) -> Option<Side> {
        Side::ALL
            .into_iter()
            .find(|&side| self.composition.docks[side.index()].iter().any(|w| w == id))
    }

    /// The first dock showing a widget right now. A widget the layout puts
    /// in two docks draws a Neovim window it holds only there.
    pub fn first_shown(&self, id: &str) -> Option<Side> {
        Side::ALL
            .into_iter()
            .find(|&side| self.visible(side) && self.active(side) == Some(id))
    }

    /// Show or hide a dock. Returns whether it's now visible. A dock with
    /// no widgets stays as it is.
    pub fn toggle(&mut self, side: Side) -> bool {
        if !self.has_widgets(side) {
            return false;
        }
        // Open, but left out for lack of room: bring it in (the one opened
        // longest ago makes way) rather than close it unseen.
        let squeezed = self.visible(side) && !self.drawn(side);
        let visible = squeezed || !self.visible(side);
        self.set_open(side, visible);
        visible
    }

    pub fn set_open(&mut self, side: Side, open: bool) {
        if self.has_widgets(side) {
            self.dock_mut(side).open = open;
            if open {
                self.opened_now(side);
            }
        }
    }

    fn opened_now(&mut self, side: Side) {
        self.opened.retain(|&s| s != side);
        self.opened.push(side);
    }

    pub fn set_size(&mut self, side: Side, size: f32) {
        self.dock_mut(side).size = size.max(MIN_DOCK_SIZE);
    }

    /// Select a widget's tab and show its dock (the first dock it's in).
    pub fn activate(&mut self, id: &str) -> Option<Side> {
        let side = self.side_of(id)?;
        let dock = self.dock_mut(side);
        dock.active = Some(id.to_string());
        dock.open = true;
        self.opened_now(side);
        Some(side)
    }

    /// Select a widget's tab in one dock.
    pub fn activate_in(&mut self, side: Side, id: &str) {
        let dock = self.dock_mut(side);
        dock.active = Some(id.to_string());
        dock.open = true;
        self.opened_now(side);
    }

    /// A plugin registered (or re-registered) a widget.
    pub fn register_widget(&mut self, id: &str) {
        self.widgets.insert(id.to_string());
    }

    pub fn unregister_widget(&mut self, id: &str) {
        self.widgets.remove(id);
    }

    /// A status item exists (a plugin's, or a built-in one).
    pub fn register_status(&mut self, id: &str) {
        self.status_items.insert(id.to_string());
    }

    pub fn unregister_status(&mut self, id: &str) {
        self.status_items.remove(id);
    }

    /// Loaded status items in one zone of a bar, left to right.
    pub fn status(&self, align: Align) -> Vec<&str> {
        self.composition.status[align.index()]
            .iter()
            .filter(|id| self.status_items.contains(id.as_str()))
            .map(String::as_str)
            .collect()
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
    use rmpv::Value;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn composition(name: &str, left: &[&str], right: &[&str]) -> Composition {
        Composition {
            name: name.into(),
            docks: [ids(left), ids(right), Vec::new()],
            ..Default::default()
        }
    }

    #[test]
    fn split_ratios_are_saved_and_old_files_still_load() {
        let dir = std::env::temp_dir().join(format!("gpui-split-{}", std::process::id()));
        let path = dir.join("layout.json");
        let mut saved = Saved::default();
        saved.splits.insert(split_key("vcs", "main"), 0.3);
        saved.save(&path).unwrap();
        assert_eq!(Saved::load(&path).splits[&split_key("vcs", "main")], 0.3);
        // A file from before layouts were composed in Lua.
        std::fs::write(
            &path,
            r#"{"left":{"open":true,"size":300,"widgets":["files"]},"status":{"left":["mode"]}}"#,
        )
        .unwrap();
        let old = Saved::load(&path);
        assert!(old.splits.is_empty());
        assert!(old.layouts.is_empty());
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
    fn without_a_layout_only_the_tab_pages_show() {
        let mut l = Layout::new(Saved::default());
        l.register_widget("files");
        for id in ["mode", "tabpages", "title", "docks"] {
            l.register_status(id);
        }
        for side in Side::ALL {
            assert!(l.widgets(side).is_empty());
            assert!(!l.visible(side));
        }
        assert!(!l.has_status_bar());
        for align in Align::ALL {
            let want: &[&str] = if align == Align::TopLeft {
                &["tabpages"]
            } else {
                &[]
            };
            assert_eq!(l.status(align), want, "{align:?}");
        }
    }

    #[test]
    fn a_layout_replaces_the_default_entirely() {
        let mut l = Layout::new(Saved::default());
        l.register_status("tabpages");
        l.register_status("title");
        let mut c = Composition::default();
        c.status[Align::TopCenter.index()] = ids(&["title"]);
        l.set_composition(c);
        assert!(l.status(Align::TopLeft).is_empty());
        assert_eq!(l.status(Align::TopCenter), ["title"]);
        // Even an empty layout: nothing of the default carries over.
        l.set_composition(Composition::default());
        for align in Align::ALL {
            assert!(l.status(align).is_empty());
        }
    }

    #[test]
    fn widgets_show_where_the_layout_lists_them_in_its_order() {
        let mut l = Layout::new(Saved::default());
        l.set_composition(composition("", &["git", "files", "outline"], &["agent"]));
        // Registered in any order; unlisted ones don't show.
        for id in ["outline", "agent", "files", "git", "registers"] {
            l.register_widget(id);
        }
        assert_eq!(l.widgets(Side::Left), ["git", "files", "outline"]);
        assert_eq!(l.widgets(Side::Right), ["agent"]);
        assert_eq!(l.side_of("registers"), None);
        assert_eq!(l.active(Side::Left), Some("git"));
    }

    #[test]
    fn listed_widgets_that_never_load_leave_no_gap() {
        let mut l = Layout::new(Saved::default());
        l.set_composition(composition("", &["a", "missing", "b"], &[]));
        l.register_widget("b");
        l.register_widget("a");
        assert_eq!(l.widgets(Side::Left), ["a", "b"]);
        l.unregister_widget("a");
        assert_eq!(l.widgets(Side::Left), ["b"]);
    }

    #[test]
    fn a_widget_can_be_in_two_docks() {
        let mut l = Layout::new(Saved::default());
        l.set_composition(composition("", &["files"], &["files", "agent"]));
        l.register_widget("files");
        l.register_widget("agent");
        l.set_open(Side::Right, true);
        assert!(l.visible(Side::Right));
        assert_eq!(l.widgets(Side::Left), ["files"]);
        assert_eq!(l.widgets(Side::Right), ["files", "agent"]);
        assert_eq!(l.side_of("files"), Some(Side::Left));
        assert_eq!(l.first_shown("files"), Some(Side::Left));
        l.set_open(Side::Left, false);
        assert_eq!(l.first_shown("files"), Some(Side::Right));
    }

    #[test]
    fn a_new_layout_moves_widgets_in_place() {
        let mut l = Layout::new(Saved::default());
        l.set_composition(composition("", &["files", "git"], &[]));
        l.register_widget("files");
        l.register_widget("git");
        l.activate("git");
        l.set_composition(composition("", &["files"], &["git"]));
        assert_eq!(l.widgets(Side::Left), ["files"]);
        assert_eq!(l.widgets(Side::Right), ["git"]);
        // The left dock's selected tab went with it.
        assert_eq!(l.active(Side::Left), Some("files"));
    }

    #[test]
    fn each_layout_remembers_its_docks() {
        let mut l = Layout::new(Saved::default());
        l.set_composition(composition("me.code", &["files"], &[]));
        l.register_widget("files");
        l.set_size(Side::Left, 400.);
        l.set_composition(composition("me.focus", &["files"], &[]));
        assert_eq!(l.dock(Side::Left).size, Side::Left.default_size());
        l.set_open(Side::Left, false);
        l.set_composition(composition("me.code", &["files"], &[]));
        assert_eq!(l.dock(Side::Left).size, 400.);
        assert!(l.visible(Side::Left));
    }

    #[test]
    fn status_items_follow_the_layout() {
        let mut l = Layout::new(Saved::default());
        let mut c = Composition::default();
        c.status[Align::Right.index()] = ids(&["search", "ruler"]);
        c.status[Align::TopLeft.index()] = ids(&["project", "ruler"]);
        l.set_composition(c);
        for id in ["ruler", "mode", "search"] {
            l.register_status(id);
        }
        assert_eq!(l.status(Align::Right), ["search", "ruler"]);
        // Not loaded (yet): takes no room.
        assert_eq!(l.status(Align::TopLeft), ["ruler"]);
        assert!(l.status(Align::Left).is_empty());
    }

    #[test]
    fn composition_parses_from_lua_table() {
        let zone = |name: &str, list: &[&str]| -> (Value, Value) {
            (
                name.into(),
                Value::Array(list.iter().map(|&s| s.into()).collect()),
            )
        };
        let v = Value::Map(vec![
            ("name".into(), "me.layout".into()),
            zone("left", &["files", "git", "files"]),
            zone("bottom", &["term"]),
            (
                "status".into(),
                Value::Map(vec![zone("right", &["ruler"]), zone("centre", &["x"])]),
            ),
            (
                "titlebar".into(),
                Value::Map(vec![zone("left", &["tabpages"])]),
            ),
            zone("nowhere", &["y"]),
        ]);
        let c = Composition::from_value(&v);
        assert_eq!(c.name, "me.layout");
        assert_eq!(c.docks[Side::Left.index()], ["files", "git"]);
        assert_eq!(c.docks[Side::Bottom.index()], ["term"]);
        assert_eq!(c.status[Align::Right.index()], ["ruler"]);
        assert_eq!(c.status[Align::Center.index()], ["x"]);
        assert_eq!(c.status[Align::TopLeft.index()], ["tabpages"]);
    }

    #[test]
    fn empty_docks_never_show() {
        let mut l = Layout::new(Saved::default());
        assert!(!l.visible(Side::Left), "open by default, but empty");
        assert!(!l.toggle(Side::Bottom));
        assert!(!l.visible(Side::Bottom));
        l.set_open(Side::Bottom, true);
        assert!(!l.visible(Side::Bottom));
        // Listed, but its plugin isn't loaded.
        l.set_composition(composition("", &["files"], &[]));
        assert!(!l.has_widgets(Side::Left));
        l.register_widget("files");
        assert!(l.has_widgets(Side::Left));
        assert!(l.visible(Side::Left));
    }

    #[test]
    fn the_status_bar_shows_when_the_layout_lists_items() {
        let mut l = Layout::new(Saved::default());
        assert!(!l.has_status_bar());
        let mut c = Composition::default();
        c.status[Align::TopLeft.index()] = ids(&["project"]);
        l.set_composition(c.clone());
        assert!(!l.has_status_bar(), "title bar items only");
        c.status[Align::Right.index()] = ids(&["ruler"]);
        l.set_composition(c);
        // Even before the item is loaded, so the editor doesn't jump.
        assert!(l.has_status_bar());
    }

    #[test]
    fn toggle_hides_and_shows_a_dock_with_widgets() {
        let mut l = Layout::new(Saved::default());
        l.set_composition(composition("", &["a"], &[]));
        l.register_widget("a");
        assert!(l.visible(Side::Left));
        assert!(!l.toggle(Side::Left));
        assert!(!l.visible(Side::Left));
        assert!(l.toggle(Side::Left));
    }

    #[test]
    fn docks_fit_the_window() {
        let mut l = Layout::new(Saved::default());
        let mut c = composition("", &["a"], &["b"]);
        c.docks[Side::Bottom.index()] = ids(&["c"]);
        l.set_composition(c);
        for id in ["a", "b", "c"] {
            l.register_widget(id);
        }
        let fit = |l: &Layout, w, h| l.fit(w, h, (300., 200.), 5.);
        // Room for everything: as saved.
        assert_eq!(fit(&l, 1280., 800.), [Some(260.), Some(260.), Some(220.)]);
        // Shrunk evenly above the floor.
        assert_eq!(fit(&l, 700., 500.), [Some(195.), Some(195.), Some(220.)]);
        l.set_size(Side::Left, 400.);
        let [left, right, _] = fit(&l, 700., 500.);
        assert!(left.unwrap() > right.unwrap() && right.unwrap() >= MIN_DOCK_SIZE);
        assert!(left.unwrap() + right.unwrap() + 10. <= 400.);
        // No room for two: the right one goes, then the left.
        assert_eq!(fit(&l, 500., 400.), [Some(195.), None, Some(195.)]);
        assert_eq!(fit(&l, 400., 300.), [None, None, None]);
        // Saved sizes are untouched.
        assert_eq!(l.dock(Side::Left).size, 400.);
        assert_eq!(l.dock(Side::Right).size, 260.);
        // The dock opened last wins the room.
        l.set_open(Side::Right, true);
        assert_eq!(fit(&l, 500., 400.), [None, Some(195.), Some(195.)]);
        l.activate("a");
        assert_eq!(fit(&l, 500., 400.), [Some(195.), None, Some(195.)]);
        // The one left out isn't drawn, though it's open.
        assert!(l.visible(Side::Right) && !l.drawn(Side::Right));
        assert!(l.drawn(Side::Left) && l.drawn(Side::Bottom));
        // Toggling the one left out brings it in instead of closing it.
        assert!(l.toggle(Side::Right));
        assert!(l.drawn(Side::Right) && !l.drawn(Side::Left));
        assert_eq!(fit(&l, 500., 400.), [None, Some(195.), Some(195.)]);
        assert!(!l.toggle(Side::Right));
        assert_eq!(fit(&l, 500., 400.), [Some(195.), None, Some(195.)]);
    }

    #[test]
    fn sizes_have_a_floor() {
        let mut l = Layout::new(Saved::default());
        l.set_size(Side::Left, 10.);
        assert_eq!(l.dock(Side::Left).size, MIN_DOCK_SIZE);
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = std::env::temp_dir().join(format!("gui-model-test-{}", std::process::id()));
        let path = dir.join("layout.json");
        let mut l = Layout::new(Saved::default());
        l.set_composition(composition("me.layout", &[], &["a"]));
        l.register_widget("a");
        l.set_size(Side::Right, 333.);
        l.saved.save(&path).unwrap();
        assert_eq!(Saved::load(&path), l.saved);
        let next = {
            let mut n = Layout::new(Saved::load(&path));
            n.set_composition(composition("me.layout", &[], &["a"]));
            n
        };
        assert_eq!(next.dock(Side::Right).size, 333.);
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(Saved::load(&path), Saved::default());
        std::fs::remove_dir_all(dir).ok();
    }
}
