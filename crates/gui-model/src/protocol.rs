//! What Lua sends the GUI: the `neovim_gpui.ui` notification's operations,
//! decoded into types. See `runtime/lua/neovim_gpui/init.lua` in nvim-ui for
//! the sending side.

use std::collections::HashMap;

use rmpv::Value;

/// A Lua function, by the id the runtime gave it.
pub type HandlerId = u64;

/// `map[key]` for a msgpack map with string keys.
pub fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value
        .as_map()?
        .iter()
        .find(|(k, _)| k.as_str() == Some(key))
        .map(|(_, v)| v)
}

fn get_str(value: &Value, key: &str) -> Option<String> {
    get(value, key).and_then(Value::as_str).map(str::to_string)
}

/// `[{ tab = handle, label = text }, ...]` as a map.
fn tab_labels(v: Option<&Value>) -> HashMap<i64, String> {
    match v {
        Some(Value::Array(l)) => l
            .iter()
            .filter_map(|e| Some((get(e, "tab")?.as_i64()?, get_str(e, "label")?)))
            .collect(),
        _ => HashMap::new(),
    }
}

/// A list of strings (anything else in it becomes "").
fn strings(value: &Value, key: &str) -> Vec<String> {
    match get(value, key) {
        Some(Value::Array(items)) => items
            .iter()
            .map(|i| i.as_str().unwrap_or_default().to_string())
            .collect(),
        _ => Vec::new(),
    }
}

/// A list of flags (anything but `true` in it is false).
fn bools(value: &Value, key: &str) -> Vec<bool> {
    match get(value, key) {
        Some(Value::Array(items)) => items.iter().map(|i| i.as_bool() == Some(true)).collect(),
        _ => Vec::new(),
    }
}

fn get_bool(value: &Value, key: &str) -> bool {
    get(value, key).and_then(Value::as_bool).unwrap_or(false)
}

fn get_i64(value: &Value, key: &str) -> Option<i64> {
    get(value, key).and_then(Value::as_i64)
}

fn get_f32(value: &Value, key: &str) -> Option<f32> {
    get(value, key)
        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|i| i as f64)))
        .map(|f| f as f32)
}

/// A `{ ["$fn"] = id }` handler reference.
fn get_handler(value: &Value, key: &str) -> Option<HandlerId> {
    get(value, key)
        .and_then(|h| get(h, "$fn"))
        .and_then(Value::as_u64)
}

/// A run of text in one highlight group, or (in badges) an icon or a
/// status dot in the group's colour.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Span {
    pub text: String,
    pub hl: Option<String>,
    /// A bundled icon's name (or a Nerd Font glyph) instead of text.
    pub icon: Option<String>,
    /// A filled dot instead of text.
    pub dot: bool,
    /// Shown on hovering an icon or dot.
    pub tooltip: Option<String>,
    /// Set in the editor's monospace font (`mono = true` on a chunk).
    pub mono: bool,
    /// Struck through (`strike = true` on a chunk), for text a change
    /// takes out.
    pub strike: bool,
}

impl Span {
    pub fn plain(text: impl Into<String>) -> Self {
        Span {
            text: text.into(),
            ..Default::default()
        }
    }

    pub fn styled(text: impl Into<String>, hl: impl Into<String>) -> Self {
        Span {
            text: text.into(),
            hl: Some(hl.into()),
            ..Default::default()
        }
    }

    /// Whether it's an icon or a dot rather than text.
    pub fn is_symbol(&self) -> bool {
        self.icon.is_some() || self.dot
    }
}

/// `{ { text, hl }, ... }` chunks. A chunk can also be a map,
/// `{ icon = name, hl = group }` or `{ dot = true, hl = group }`. A text
/// chunk can carry a style in a third element, `{ text, hl, { mono = true,
/// strike = true } }`.
pub fn decode_spans(value: Option<&Value>) -> Vec<Span> {
    let Some(Value::Array(chunks)) = value else {
        return match value.and_then(Value::as_str) {
            Some(s) => vec![Span::plain(s)],
            None => Vec::new(),
        };
    };
    chunks
        .iter()
        .filter_map(|c| {
            if c.is_map() {
                let icon = get_str(c, "icon");
                let dot = get_bool(c, "dot");
                return (icon.is_some() || dot).then(|| Span {
                    text: String::new(),
                    hl: get_str(c, "hl"),
                    icon,
                    dot,
                    tooltip: get_tooltip(c),
                    ..Default::default()
                });
            }
            let parts = c.as_array()?;
            let style = parts.get(2).filter(|s| s.is_map());
            Some(Span {
                text: parts.first()?.as_str()?.to_string(),
                hl: parts.get(1).and_then(Value::as_str).map(str::to_string),
                mono: style.is_some_and(|s| get_bool(s, "mono")),
                strike: style.is_some_and(|s| get_bool(s, "strike")),
                ..Default::default()
            })
        })
        .collect()
}

pub fn spans_text(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

/// A highlight group's attributes, from `nvim_get_hl`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Style {
    pub fg: Option<u32>,
    pub bg: Option<u32>,
    pub sp: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub reverse: bool,
}

impl Style {
    fn decode(v: &Value) -> Style {
        let color = |k| get(v, k).and_then(Value::as_u64).map(|c| c as u32);
        let mut style = Style {
            fg: color("fg"),
            bg: color("bg"),
            sp: color("sp"),
            bold: get_bool(v, "bold"),
            italic: get_bool(v, "italic"),
            underline: get_bool(v, "underline"),
            strikethrough: get_bool(v, "strikethrough"),
            reverse: get_bool(v, "reverse"),
        };
        if style.reverse {
            std::mem::swap(&mut style.fg, &mut style.bg);
        }
        style
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    Between,
    /// Rows: children as tall as the row (`align = "stretch"`).
    Stretch,
}

impl Align {
    fn decode(v: &Value, key: &str) -> Align {
        match get(v, key).and_then(Value::as_str) {
            Some("center") => Align::Center,
            Some("end") => Align::End,
            Some("between") => Align::Between,
            Some("stretch") => Align::Stretch,
            _ => Align::Start,
        }
    }
}

/// Layout props shared by rows and columns.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Container {
    pub children: Vec<Element>,
    pub gap: f32,
    pub pad: f32,
    pub align: Align,
    pub justify: Align,
    pub grow: bool,
    pub scroll: bool,
    /// While scrolled to the bottom, stay there as content grows (a chat).
    pub follow: bool,
    /// Rows: children that don't fit go onto another line.
    pub wrap: bool,
    /// A background and edge from the design's surfaces: `"raised"` (a
    /// card above the panel), `"outline"` (an edge only) or `"sunken"` (the
    /// editor's background, for output).
    pub surface: Option<String>,
}

/// An entry in a context menu.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuItem {
    /// Names a row action, for items that list theirs (`Item::actions`).
    pub id: Option<String>,
    pub label: Vec<Span>,
    pub icon: Option<String>,
    pub on_click: Option<HandlerId>,
    pub disabled: bool,
    /// A key hint shown at the right (`key` on a button or a widget key).
    pub key: Option<String>,
}

/// One choice of a [`Element::Select`].
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub value: String,
    pub label: Vec<Span>,
    pub icon: Option<String>,
    pub tooltip: Option<String>,
}

/// A column of a table (`gui.table`): a list whose items have `cells`.
#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    /// Names the cell in each item's `cells`, and the width the user
    /// dragged it to.
    pub key: String,
    pub label: Vec<Span>,
    /// Pixels, before the user drags it. A column without one takes the
    /// space left (the first such column, if none `grow`s).
    pub width: Option<f32>,
    /// `align = "end"`: numbers.
    pub align_end: bool,
    /// Takes the space left over.
    pub grow: bool,
}

/// A widget's content: a tree of these.
#[derive(Debug, Clone, PartialEq)]
pub enum Element {
    Col(Container),
    Row(Container),
    Text {
        spans: Vec<Span>,
        wrap: bool,
        grow: bool,
        /// In the editor's monospace font: code, paths, hashes.
        mono: bool,
        /// `size = "small"`: secondary text.
        small: bool,
        /// `align = "center"` or `"end"`: how its lines sit across its
        /// width (an empty state's sentence under a centred icon).
        align: Align,
        /// Shown on hovering it (what a timing is made of, a full path).
        tooltip: Option<String>,
    },
    Icon {
        glyph: String,
        hl: Option<String>,
        tooltip: Option<String>,
    },
    Button {
        label: Vec<Span>,
        icon: Option<String>,
        tooltip: Option<String>,
        on_click: Option<HandlerId>,
        disabled: bool,
        hl: Option<String>,
        /// A toggle that's on.
        pressed: bool,
        /// A toggle (`pressed` given, `true` or `false`), not a plain
        /// button: a stop for the keyboard in a dock's Normal mode.
        toggle: bool,
        /// A key (Neovim notation) that clicks it while the widget has
        /// focus, shown in its tooltip.
        key: Option<String>,
        /// Also show `key` after the label, as a muted hint: for a key
        /// that works while the keyboard is somewhere else (a prompt).
        show_key: bool,
    },
    /// A choice of one value: a dropdown, or a segmented control.
    Select {
        items: Vec<Choice>,
        value: Option<String>,
        on_change: Option<HandlerId>,
        segmented: bool,
        placeholder: Vec<Span>,
        tooltip: Option<String>,
        disabled: bool,
        /// A key that moves to the next choice while the widget has focus.
        key: Option<String>,
    },
    /// Lines of a process's output from a log model, in the editor's font.
    Log {
        model: u64,
        grow: bool,
        /// Stay at the end as lines are added, unless scrolled up.
        follow: bool,
        empty: Vec<Span>,
    },
    Section {
        /// Names the section for remembering whether it's collapsed, when
        /// its title changes (defaults to the title).
        id: Option<String>,
        title: Vec<Span>,
        collapsed: bool,
        actions: Vec<Element>,
        on_toggle: Option<HandlerId>,
        body: Container,
    },
    Badge {
        text: Vec<Span>,
        hl: Option<String>,
    },
    Spacer,
    Divider,
    Spinner,
    /// A virtualized list or tree showing a model (see [`crate::model`]).
    List {
        model: u64,
        tree: bool,
        on_open: Option<HandlerId>,
        on_select: Option<HandlerId>,
        on_near_end: Option<HandlerId>,
        menu: Vec<MenuItem>,
        /// A Lua function that makes the menu for the item right-clicked;
        /// it answers with [`Op::Menu`].
        menu_fn: Option<HandlerId>,
        /// Icon buttons at the right of the hovered and selected rows.
        row_actions: Vec<MenuItem>,
        empty: Vec<Span>,
        grow: bool,
        /// As tall as its rows up to this many, then it scrolls (and doesn't
        /// grow). An empty list is one row tall.
        max_rows: Option<usize>,
        /// A table (`gui.table`): a header, and each row's `cells` in these
        /// columns instead of its text.
        columns: Vec<Column>,
        /// The column the rows are sorted by, and whether descending: an
        /// arrow in its header.
        sort: Option<(String, bool)>,
        /// A header was clicked: `{ key, desc }`, the plugin sorts.
        on_sort: Option<HandlerId>,
        /// Names the table, for the column widths the user drags.
        id: Option<String>,
        /// Rows can be dragged to another place in the list (not into a
        /// tree node): `{ key, index }`, the plugin moves it.
        on_move: Option<HandlerId>,
    },
    /// A bar that fills as work gets done.
    Progress {
        /// 0 to 1, or `None` for work of unknown length (a moving bar).
        value: Option<f32>,
        label: Vec<Span>,
        hl: Option<String>,
    },
    /// A box with a label that turns an option on or off.
    Checkbox {
        label: Vec<Span>,
        /// Quieter text under the label.
        desc: Vec<Span>,
        checked: bool,
        on_change: Option<HandlerId>,
        disabled: bool,
        tooltip: Option<String>,
        key: Option<String>,
    },
    /// Rendered Markdown from a text model.
    Markdown {
        model: u64,
        grow: bool,
        /// Fill the space left and scroll by itself.
        scroll: bool,
        /// Scroll (this element, or the scrolling column it's in) so the
        /// block from this source line (1-based) is at the top. Applied
        /// when it changes, and again when the text does.
        scroll_to_line: Option<u64>,
        /// Changing it scrolls to `scroll_to_line` again, even when the
        /// line is the same.
        scroll_token: Option<u64>,
        /// The folder relative image paths are found in.
        base: Option<String>,
        /// Called with `{ url, via }` when a link is clicked, instead of
        /// the default (see `gui.markdown`).
        on_link: Option<HandlerId>,
    },
    /// Two panes with a divider the user drags: side by side when the
    /// element is wide enough, stacked when it isn't.
    Split {
        /// Names the split, so the dragged ratio is remembered.
        id: String,
        /// The first pane's share of the space, before the user drags it.
        ratio: f32,
        /// `Vertical`: side by side (a vertical divider); `Horizontal`:
        /// stacked.
        layout: TabsLayout,
        /// With `TabsLayout::Auto`, the narrowest the element can be to
        /// put the panes side by side, in pixels.
        min_width: f32,
        /// The smallest either pane can be dragged to, in pixels.
        min_size: f32,
        /// The panes: the first two children.
        body: Container,
    },
    /// A text field.
    Input {
        key: String,
        value: Option<String>,
        placeholder: Vec<Span>,
        multiline: bool,
        on_change: Option<HandlerId>,
        on_submit: Option<HandlerId>,
        grow: bool,
        /// Takes the keyboard when its dock gets focus.
        autofocus: bool,
        /// In the editor's monospace font: keys, code being typed.
        mono: bool,
        /// Empty the field on submit (default true).
        clear_on_submit: bool,
        /// Earlier entries, oldest first: Up and Down walk them in a
        /// one-line field.
        history: Vec<String>,
    },
    /// A Neovim window: an external window (`gui.buffer{}` opens one) drawn
    /// here and sized to fit. `None` while the widget is hidden.
    Buffer {
        win: Option<u64>,
    },
    /// A tab bar over its body: vertical tabs on the right when there's room
    /// for them, otherwise a strip along the top.
    Tabs {
        items: Vec<TabItem>,
        active: Option<String>,
        on_select: Option<HandlerId>,
        on_close: Option<HandlerId>,
        actions: Vec<Element>,
        layout: TabsLayout,
        /// With `TabsLayout::Auto`, the narrowest the element can be to
        /// show tabs on the right, in pixels.
        min_width: f32,
        body: Container,
    },
    /// Something this version doesn't know how to draw.
    Unknown(String),
}

/// Where the keyboard goes in a widget that's given it ([`Op::Focus`]).
#[derive(Debug, Clone, PartialEq)]
pub enum FocusTo {
    /// Normal mode, on the field or row that had the keyboard last
    /// (`widget:focus()`).
    Normal,
    /// Normal mode, on the widget's list (`widget:focus({ list = true })`).
    List,
    /// Insert mode in the widget's main field, its `autofocus` one
    /// (`widget:focus({ insert = true })`); Normal mode when it has none.
    Main,
    /// Insert mode in the text field with this key
    /// (`widget:focus_input(key)`).
    Field(String),
}

/// One tab of a [`Element::Tabs`].
#[derive(Debug, Clone, PartialEq)]
pub struct TabItem {
    pub key: String,
    pub label: Vec<Span>,
    pub icon: Option<String>,
    pub icon_hl: Option<String>,
    pub tooltip: Option<String>,
}

/// Where a tab bar goes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum TabsLayout {
    /// On the right when wide enough, else on top.
    #[default]
    Auto,
    Vertical,
    Horizontal,
}

fn decode_children(v: &Value) -> Vec<Element> {
    match get(v, "c") {
        Some(Value::Array(c)) => c.iter().map(Element::decode).collect(),
        _ => Vec::new(),
    }
}

fn decode_container(v: &Value) -> Container {
    Container {
        children: decode_children(v),
        gap: get_f32(v, "gap").unwrap_or(0.),
        pad: get_f32(v, "pad").unwrap_or(0.),
        align: Align::decode(v, "align"),
        justify: Align::decode(v, "justify"),
        grow: get_bool(v, "grow"),
        scroll: get_bool(v, "scroll"),
        follow: get_bool(v, "follow"),
        wrap: get_bool(v, "wrap"),
        surface: get_str(v, "surface"),
    }
}

fn decode_menu(v: &Value, key: &str) -> Vec<MenuItem> {
    match get(v, key) {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| MenuItem {
                id: get_key(item, "id"),
                label: decode_spans(get(item, "label")),
                icon: get_str(item, "icon"),
                on_click: get_handler(item, "on_click"),
                disabled: get_bool(item, "disabled"),
                key: get_str(item, "key"),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// A key: a string, or a number given as one.
fn get_key(v: &Value, key: &str) -> Option<String> {
    match get(v, key)? {
        Value::String(s) => s.as_str().map(str::to_string),
        Value::Nil => None,
        other => Some(other.to_string()),
    }
}

/// A tooltip: plain text, or spans flattened to their text.
fn get_tooltip(v: &Value) -> Option<String> {
    get(v, "tooltip").map(|t| spans_text(&decode_spans(Some(t))))
}

/// The model an element shows (0, which no model has, when it names none).
fn get_model(v: &Value) -> u64 {
    get(v, "model").and_then(Value::as_u64).unwrap_or(0)
}

/// An array of elements.
fn decode_elements(v: &Value, key: &str) -> Vec<Element> {
    match get(v, key) {
        Some(Value::Array(a)) => a.iter().map(Element::decode).collect(),
        _ => Vec::new(),
    }
}

impl TabsLayout {
    /// From a `vertical` prop: true, false, or unset for automatic.
    fn decode(v: &Value) -> TabsLayout {
        match get(v, "vertical") {
            Some(Value::Boolean(true)) => TabsLayout::Vertical,
            Some(Value::Boolean(false)) => TabsLayout::Horizontal,
            _ => TabsLayout::Auto,
        }
    }
}

impl Element {
    pub fn decode(v: &Value) -> Element {
        let t = get(v, "t").and_then(Value::as_str).unwrap_or("");
        match t {
            "col" => Element::Col(decode_container(v)),
            "row" => Element::Row(decode_container(v)),
            "text" => Element::Text {
                spans: decode_spans(get(v, "text")),
                wrap: get(v, "wrap").and_then(Value::as_bool).unwrap_or(true),
                grow: get_bool(v, "grow"),
                mono: get_bool(v, "mono"),
                small: get_str(v, "size").as_deref() == Some("small"),
                align: Align::decode(v, "align"),
                tooltip: get_tooltip(v),
            },
            "icon" => Element::Icon {
                glyph: get_str(v, "glyph").unwrap_or_default(),
                hl: get_str(v, "hl"),
                tooltip: get_tooltip(v),
            },
            "button" => Element::Button {
                label: decode_spans(get(v, "label")),
                icon: get_str(v, "icon"),
                tooltip: get_tooltip(v),
                on_click: get_handler(v, "on_click"),
                disabled: get_bool(v, "disabled"),
                hl: get_str(v, "hl"),
                pressed: get_bool(v, "pressed"),
                toggle: matches!(get(v, "pressed"), Some(Value::Boolean(_))),
                key: get_str(v, "key"),
                show_key: get_bool(v, "show_key"),
            },
            "select" => Element::Select {
                items: match get(v, "items") {
                    Some(Value::Array(items)) => items
                        .iter()
                        .filter_map(|item| {
                            let value = get_key(item, "value")?;
                            let label = decode_spans(get(item, "label"));
                            Some(Choice {
                                label: if label.is_empty() {
                                    vec![Span::plain(value.clone())]
                                } else {
                                    label
                                },
                                value,
                                icon: get_str(item, "icon"),
                                tooltip: get_tooltip(item),
                            })
                        })
                        .collect(),
                    _ => Vec::new(),
                },
                value: get_key(v, "value"),
                on_change: get_handler(v, "on_change"),
                segmented: get_bool(v, "segmented"),
                placeholder: decode_spans(get(v, "placeholder")),
                tooltip: get_tooltip(v),
                disabled: get_bool(v, "disabled"),
                key: get_str(v, "key"),
            },
            "log" => Element::Log {
                model: get_model(v),
                grow: get(v, "grow").and_then(Value::as_bool).unwrap_or(true),
                follow: get(v, "follow").and_then(Value::as_bool).unwrap_or(true),
                empty: decode_spans(get(v, "empty")),
            },
            "section" => Element::Section {
                id: get_str(v, "id"),
                title: decode_spans(get(v, "title")),
                collapsed: get_bool(v, "collapsed"),
                actions: decode_elements(v, "actions"),
                on_toggle: get_handler(v, "on_toggle"),
                body: decode_container(v),
            },
            "badge" => Element::Badge {
                text: decode_spans(get(v, "text")),
                hl: get_str(v, "hl"),
            },
            "spacer" => Element::Spacer,
            "divider" => Element::Divider,
            "spinner" => Element::Spinner,
            "list" | "tree" => Element::List {
                model: get_model(v),
                tree: t == "tree",
                on_open: get_handler(v, "on_open"),
                on_select: get_handler(v, "on_select"),
                on_near_end: get_handler(v, "on_near_end"),
                menu: decode_menu(v, "menu"),
                menu_fn: get_handler(v, "menu"),
                row_actions: decode_menu(v, "row_actions"),
                empty: decode_spans(get(v, "empty")),
                grow: get(v, "grow").and_then(Value::as_bool).unwrap_or(true),
                max_rows: get_f32(v, "max_rows").map(|n| n.max(1.) as usize),
                columns: match get(v, "columns") {
                    Some(Value::Array(cols)) => cols
                        .iter()
                        .filter_map(|c| {
                            Some(Column {
                                key: get_key(c, "key")?,
                                label: decode_spans(get(c, "label")),
                                width: get_f32(c, "width").map(|w| w.max(16.)),
                                align_end: get_str(c, "align").as_deref() == Some("end"),
                                grow: get_bool(c, "grow"),
                            })
                        })
                        .collect(),
                    _ => Vec::new(),
                },
                sort: get(v, "sort").and_then(|s| Some((get_key(s, "key")?, get_bool(s, "desc")))),
                on_sort: get_handler(v, "on_sort"),
                id: get_key(v, "id"),
                on_move: get_handler(v, "on_move"),
            },
            "progress" => Element::Progress {
                value: get_f32(v, "value").map(|x| x.clamp(0., 1.)),
                label: decode_spans(get(v, "label")),
                hl: get_str(v, "hl"),
            },
            "checkbox" => Element::Checkbox {
                label: decode_spans(get(v, "label")),
                desc: decode_spans(get(v, "desc")),
                checked: get_bool(v, "checked"),
                on_change: get_handler(v, "on_change"),
                disabled: get_bool(v, "disabled"),
                tooltip: get_tooltip(v),
                key: get_str(v, "key"),
            },
            "markdown" => Element::Markdown {
                model: get_model(v),
                grow: get_bool(v, "grow"),
                scroll: get_bool(v, "scroll"),
                scroll_to_line: get_f32(v, "scroll_to_line").map(|n| n.max(1.) as u64),
                scroll_token: get_f32(v, "scroll_token").map(|n| n.max(0.) as u64),
                base: get_str(v, "base"),
                on_link: get_handler(v, "on_link"),
            },
            "split" => Element::Split {
                id: get_key(v, "id").unwrap_or_default(),
                ratio: get_f32(v, "ratio").unwrap_or(0.5).clamp(0.05, 0.95),
                layout: TabsLayout::decode(v),
                min_width: get_f32(v, "min_width").unwrap_or(560.),
                min_size: get_f32(v, "min_size").unwrap_or(120.).max(0.),
                body: decode_container(v),
            },
            "input" => Element::Input {
                key: get_str(v, "key").unwrap_or_default(),
                value: get_str(v, "value"),
                placeholder: decode_spans(get(v, "placeholder")),
                multiline: get_bool(v, "multiline"),
                on_change: get_handler(v, "on_change"),
                on_submit: get_handler(v, "on_submit"),
                grow: get_bool(v, "grow"),
                autofocus: get_bool(v, "autofocus"),
                mono: get_bool(v, "mono"),
                clear_on_submit: get(v, "clear_on_submit")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                history: match get(v, "history") {
                    Some(Value::Array(h)) => h
                        .iter()
                        .filter_map(|e| e.as_str().map(str::to_string))
                        .collect(),
                    _ => Vec::new(),
                },
            },
            "buffer" => Element::Buffer {
                win: get(v, "win").and_then(Value::as_u64),
            },
            "tab_view" => Element::Tabs {
                items: match get(v, "items") {
                    Some(Value::Array(items)) => items
                        .iter()
                        .filter_map(|item| {
                            Some(TabItem {
                                key: get_key(item, "key")?,
                                label: decode_spans(get(item, "label")),
                                icon: get_str(item, "icon"),
                                icon_hl: get_str(item, "icon_hl"),
                                tooltip: get_tooltip(item),
                            })
                        })
                        .collect(),
                    _ => Vec::new(),
                },
                active: get_key(v, "active"),
                on_select: get_handler(v, "on_select"),
                on_close: get_handler(v, "on_close"),
                actions: decode_elements(v, "actions"),
                layout: TabsLayout::decode(v),
                min_width: get_f32(v, "min_width").unwrap_or(560.),
                body: decode_container(v),
            },
            other => Element::Unknown(other.to_string()),
        }
    }
}

/// `vim.ui.select()` (items) or `vim.ui.input()` (`input`), answered with
/// `_picked(id, index or text, alt)`; a removed item is told with
/// `_picker_removed(id, index)`.
#[derive(Debug, Clone, PartialEq)]
pub struct PickerSpec {
    pub id: u64,
    pub prompt: Option<String>,
    pub items: Vec<String>,
    /// Muted text after each item (a folder's path); empty for none.
    pub details: Vec<String>,
    /// An icon before each item (a Lucide name); empty for none.
    pub icons: Vec<String>,
    /// Items shown whatever is typed (after the matches): "Open Folder…".
    pub pinned: Vec<bool>,
    /// Items with a remove button (and Shift+Delete).
    pub removable: Vec<bool>,
    /// What Ctrl+Enter (Cmd+Enter on macOS) does to the selected item, for
    /// the footer ("new window"); `None` when it does nothing else.
    pub alt: Option<String>,
    pub input: bool,
    pub default: Option<String>,
}

/// A widget a plugin registered.
#[derive(Debug, Clone, PartialEq)]
pub struct WidgetSpec {
    pub id: String,
    pub title: Vec<Span>,
    pub icon: Option<String>,
    /// Keys (Neovim notation) the widget handles itself while focused.
    pub keys: Vec<String>,
    /// What some of those keys do, for the widget's key help: (lhs, desc).
    pub key_descs: Vec<(String, String)>,
    /// A count or a dot on its dock tab (problems found, changes).
    pub badge: Option<TabBadge>,
    /// The badge's colour (a `gui.*` token or a group).
    pub badge_hl: Option<String>,
}

/// What a widget's dock tab shows beside its icon (`w:update{ badge }`).
#[derive(Debug, Clone, PartialEq)]
pub enum TabBadge {
    Count(String),
    Dot,
}

/// One buffer tab of a window's strip.
#[derive(Debug, Clone, PartialEq)]
pub struct BufTab {
    pub buf: u64,
    pub name: String,
    /// A hint to tell tabs with the same name apart (their folder).
    pub desc: Option<String>,
    pub tooltip: Option<String>,
    pub modified: bool,
    /// A plugin is working on the buffer (`'busy'`).
    pub busy: bool,
    pub icon: Option<String>,
    pub icon_hl: Option<String>,
}

/// The tab strip of one Neovim window.
#[derive(Debug, Clone, PartialEq)]
pub struct WinTabs {
    pub win: u64,
    /// The buffer the window shows.
    pub active: u64,
    pub tabs: Vec<BufTab>,
    /// With no tabs: what the strip says instead ("Quickfix list"), if
    /// anything.
    pub title: Option<WinTitle>,
}

/// The header of a window that has no tabs (the quickfix list): not a tab,
/// so it can't be closed or dragged.
#[derive(Debug, Clone, PartialEq)]
pub struct WinTitle {
    pub name: String,
    /// What it's showing (the command that filled the list).
    pub desc: Option<String>,
    pub tooltip: Option<String>,
    pub icon: Option<String>,
    pub icon_hl: Option<String>,
}

impl WinTabs {
    fn decode(v: &Value) -> Option<WinTabs> {
        Some(WinTabs {
            win: get(v, "win")?.as_u64()?,
            active: get(v, "active").and_then(Value::as_u64).unwrap_or(0),
            tabs: match get(v, "tabs") {
                Some(Value::Array(tabs)) => tabs
                    .iter()
                    .filter_map(|t| {
                        Some(BufTab {
                            buf: get(t, "buf")?.as_u64()?,
                            name: get_str(t, "name").unwrap_or_default(),
                            desc: get_str(t, "desc"),
                            tooltip: get_str(t, "tooltip"),
                            modified: get_bool(t, "modified"),
                            busy: get_bool(t, "busy"),
                            icon: get_str(t, "icon"),
                            icon_hl: get_str(t, "icon_hl"),
                        })
                    })
                    .collect(),
                _ => Vec::new(),
            },
            title: get(v, "title").and_then(|t| {
                Some(WinTitle {
                    name: get_str(t, "name")?,
                    desc: get_str(t, "desc"),
                    tooltip: get_str(t, "tooltip"),
                    icon: get_str(t, "icon"),
                    icon_hl: get_str(t, "icon_hl"),
                })
            }),
        })
    }
}

/// A notification from `gui.notify`, shown with the messages.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub id: u64,
    pub text: String,
    /// A `vim.log.levels` value.
    pub level: i64,
    pub actions: Vec<MenuItem>,
    /// Milliseconds before it goes, or `None` for the default (it stays
    /// while it has actions).
    pub timeout: Option<u64>,
}

/// A status bar item.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusSpec {
    pub id: String,
    pub icon: Option<String>,
    pub icon_hl: Option<String>,
    pub text: Vec<Span>,
    pub tooltip: Option<String>,
    pub on_click: Option<HandlerId>,
    /// Work in progress: a spinner in place of the icon.
    pub busy: bool,
    /// Right-click menu entries.
    pub menu: Vec<MenuItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Theme(HashMap<String, Style>),
    /// The colorscheme's 16 terminal colours (`None` where unset).
    TerminalColors(Vec<Option<u32>>),
    Widget(WidgetSpec),
    Unwidget(String),
    Tree {
        id: String,
        tree: Element,
        /// Counts the widget's trees: the GUI tells Lua when it has one
        /// (`_applied`), so Lua can let go of the handlers of older ones.
        generation: Option<u64>,
    },
    Show(String),
    /// Close the widget's dock, if it's the tab showing there.
    Hide(String),
    /// Give a widget the keyboard, in the mode and place `to` says.
    /// Moves the keyboard: `moves_focus` in the runtime's init.lua lists it.
    Focus {
        id: String,
        to: FocusTo,
    },
    /// Give the editor keyboard focus back.
    /// Moves the keyboard: `moves_focus` in the runtime's init.lua lists it.
    FocusEditor,
    /// The command line a widget opened with `:` closed, and its command
    /// has run; `moved` if the command moved the keyboard itself.
    CmdlineDone {
        id: String,
        moved: bool,
    },
    /// `<C-w>` and a direction (`h`, `j`, `k`, `l`, `w`, `p`, `c`) that
    /// leaves Neovim's windows toward a dock, from the editor (`widget`
    /// is `None`) or from a Neovim window a widget shows.
    /// Moves the keyboard: `moves_focus` in the runtime's init.lua lists it.
    Wincmd {
        dir: String,
        widget: Option<String>,
    },
    /// Open a dock and give the keyboard to the widget showing in it.
    /// Moves the keyboard: `moves_focus` in the runtime's init.lua lists it.
    FocusDock(crate::layout::Side),
    /// The keys the user mapped to the docks' and widgets' commands, by
    /// action (`toggle-left`, `focus-file-tree`), for tooltips; every key
    /// mapped to one of them (`mapped`, as `keytrans()` writes them), which
    /// a panel runs; and 'timeoutlen' (`None` with 'notimeout'): how long a
    /// panel waits for the rest of one of more than one key.
    Shortcuts {
        keys: HashMap<String, String>,
        mapped: Vec<String>,
        timeoutlen: Option<u64>,
    },
    Status(StatusSpec),
    Unstatus(String),
    Dock {
        action: String,
        side: crate::layout::Side,
    },
    /// The user's layout: what goes in each dock and bar zone.
    Layout(crate::layout::Composition),
    /// The buffer tabs of the windows on screen (all of them, each time).
    Tabs {
        current: u64,
        wins: Vec<WinTabs>,
        /// Names for tab pages (by handle) that set one, for the layouts in
        /// the status bar.
        labels: HashMap<i64, String>,
        /// What the layouts are called otherwise: the title of the buffer
        /// each tab page shows (by handle).
        names: HashMap<i64, String>,
    },
    /// Ask the user to pick from a list or type something.
    Picker(PickerSpec),
    /// Open another window of the app, with its own Neovim, in `cwd`.
    /// With `reuse`, a window already open there comes to the front instead.
    NewWindow {
        cwd: Option<String>,
        reuse: bool,
    },
    /// Ask for a folder with the platform's picker and open a window there.
    OpenFolder,
    /// Take a folder off the recent folders.
    ForgetRecentFolder(String),
    /// Move this window to the folder `cwd`. Unless `confirmed`, a window
    /// already there comes to the front instead, or Lua is asked
    /// (`_switch_folder`) what to do with unsaved changes first; confirmed,
    /// this window's Neovim quits and a new one starts there.
    SwitchFolder {
        cwd: String,
        confirmed: bool,
    },
    /// Changes to a list, tree or text model.
    Model(crate::model::ModelOp),
    /// A notification, maybe with buttons (`gui.notify`).
    Notify(Notice),
    /// Close a notification.
    Unnotify(u64),
    /// The context menu a list's `menu` function made for an item.
    Menu {
        widget: String,
        key: String,
        items: Vec<MenuItem>,
    },
    Unknown(String),
}

impl Op {
    pub fn decode(v: &Value) -> Option<Op> {
        let kind = get(v, "op").and_then(Value::as_str).unwrap_or("");
        let id = || get_str(v, "id");
        Some(match kind {
            "theme" => Op::Theme(
                get(v, "groups")
                    .and_then(Value::as_map)
                    .map(|m| {
                        m.iter()
                            .filter_map(|(k, v)| Some((k.as_str()?.to_string(), Style::decode(v))))
                            .collect()
                    })
                    .unwrap_or_default(),
            ),
            "terminal_colors" => Op::TerminalColors(match get(v, "colors") {
                Some(Value::Array(c)) => c.iter().map(|c| c.as_u64().map(|c| c as u32)).collect(),
                _ => Vec::new(),
            }),
            "widget" => Op::Widget(WidgetSpec {
                id: id()?,
                title: decode_spans(get(v, "title")),
                icon: get_str(v, "icon"),
                keys: match get(v, "keys") {
                    Some(Value::Array(keys)) => keys
                        .iter()
                        .filter_map(|k| k.as_str().map(str::to_string))
                        .collect(),
                    _ => Vec::new(),
                },
                key_descs: match get(v, "key_descs") {
                    Some(Value::Map(descs)) => {
                        let mut descs: Vec<(String, String)> = descs
                            .iter()
                            .filter_map(|(k, d)| Some((k.as_str()?.into(), d.as_str()?.into())))
                            .collect();
                        descs.sort();
                        descs
                    }
                    _ => Vec::new(),
                },
                badge: match get(v, "badge") {
                    Some(Value::Boolean(true)) => Some(TabBadge::Dot),
                    Some(Value::String(t)) => t.as_str().map(|t| TabBadge::Count(t.to_string())),
                    _ => None,
                },
                badge_hl: get_str(v, "badge_hl"),
            }),
            "unwidget" => Op::Unwidget(id()?),
            "tree" => Op::Tree {
                id: id()?,
                tree: get(v, "tree").map_or(Element::Unknown(String::new()), Element::decode),
                generation: get(v, "gen").and_then(Value::as_u64),
            },
            "show" => Op::Show(id()?),
            "hide" => Op::Hide(id()?),
            "focus" => Op::Focus {
                id: id()?,
                to: match get_key(v, "input") {
                    Some(key) => FocusTo::Field(key),
                    None if get_bool(v, "insert") => FocusTo::Main,
                    None if get_bool(v, "list") => FocusTo::List,
                    None => FocusTo::Normal,
                },
            },
            "focus_editor" => Op::FocusEditor,
            "cmdline_done" => Op::CmdlineDone {
                id: id()?,
                moved: get_bool(v, "moved"),
            },
            "wincmd" => Op::Wincmd {
                dir: get_str(v, "dir")?,
                widget: get_str(v, "widget"),
            },
            "status" => Op::Status(StatusSpec {
                id: id()?,
                icon: get_str(v, "icon"),
                icon_hl: get_str(v, "icon_hl"),
                text: decode_spans(get(v, "text")),
                tooltip: get_str(v, "tooltip"),
                on_click: get_handler(v, "on_click"),
                busy: get_bool(v, "busy"),
                menu: decode_menu(v, "menu"),
            }),
            "unstatus" => Op::Unstatus(id()?),
            "dock" => Op::Dock {
                action: get_str(v, "action")?,
                side: crate::layout::Side::parse(get(v, "side")?.as_str()?)?,
            },
            "focus_dock" => Op::FocusDock(crate::layout::Side::parse(get(v, "side")?.as_str()?)?),
            "shortcuts" => Op::Shortcuts {
                keys: match get(v, "keys") {
                    Some(Value::Map(keys)) => keys
                        .iter()
                        .filter_map(|(k, v)| {
                            Some((k.as_str()?.to_string(), v.as_str()?.to_string()))
                        })
                        .collect(),
                    _ => HashMap::new(),
                },
                mapped: match get(v, "mapped") {
                    Some(Value::Array(keys)) => keys
                        .iter()
                        .filter_map(|k| Some(k.as_str()?.to_string()))
                        .collect(),
                    _ => Vec::new(),
                },
                timeoutlen: get(v, "timeoutlen").and_then(Value::as_u64),
            },
            "layout" => Op::Layout(crate::layout::Composition::from_value(v)),
            "tabs" => Op::Tabs {
                current: get(v, "current").and_then(Value::as_u64).unwrap_or(0),
                wins: match get(v, "wins") {
                    Some(Value::Array(w)) => w.iter().filter_map(WinTabs::decode).collect(),
                    _ => Vec::new(),
                },
                labels: tab_labels(get(v, "labels")),
                names: tab_labels(get(v, "names")),
            },
            "picker" => Op::Picker(PickerSpec {
                id: get(v, "id").and_then(Value::as_u64)?,
                prompt: get_str(v, "prompt"),
                items: strings(v, "items"),
                details: strings(v, "details"),
                icons: strings(v, "icons"),
                pinned: bools(v, "pinned"),
                removable: bools(v, "removable"),
                alt: get_str(v, "alt"),
                input: get_bool(v, "input"),
                default: get_str(v, "default"),
            }),
            "new_window" => Op::NewWindow {
                cwd: get_str(v, "cwd"),
                reuse: get_bool(v, "reuse"),
            },
            "open_folder" => Op::OpenFolder,
            "forget_recent_folder" => Op::ForgetRecentFolder(get_str(v, "path")?),
            "switch_folder" => Op::SwitchFolder {
                cwd: get_str(v, "cwd")?,
                confirmed: get_bool(v, "confirmed"),
            },
            "model" => Op::Model(crate::model::ModelOp::decode(v)?),
            "notify" => Op::Notify(Notice {
                id: get(v, "id").and_then(Value::as_u64)?,
                text: get_str(v, "text").unwrap_or_default(),
                level: get_i64(v, "level").unwrap_or(2),
                actions: decode_menu(v, "actions"),
                timeout: get(v, "timeout").and_then(Value::as_u64),
            }),
            "unnotify" => Op::Unnotify(get(v, "id").and_then(Value::as_u64)?),
            "menu" => Op::Menu {
                widget: get_str(v, "widget")?,
                key: get_key(v, "key")?,
                items: decode_menu(v, "items"),
            },
            other => Op::Unknown(other.to_string()),
        })
    }
}

impl Element {
    /// Call `f` on this element and everything inside it.
    pub fn visit<'a>(&'a self, f: &mut impl FnMut(&'a Element)) {
        f(self);
        match self {
            Element::Col(c) | Element::Row(c) => c.children.iter().for_each(|e| e.visit(f)),
            Element::Section { actions, body, .. } | Element::Tabs { actions, body, .. } => {
                actions.iter().for_each(|e| e.visit(f));
                body.children.iter().for_each(|e| e.visit(f));
            }
            Element::Split { body, .. } => body.children.iter().for_each(|e| e.visit(f)),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visit_reaches_a_tab_views_body() {
        let tree = map(vec![
            ("t", "tab_view".into()),
            (
                "c",
                Value::Array(vec![map(vec![
                    ("t", "buffer".into()),
                    ("win", 1001.into()),
                ])]),
            ),
        ]);
        let mut wins = Vec::new();
        Element::decode(&tree).visit(&mut |el| {
            if let Element::Buffer { win: Some(w) } = el {
                wins.push(*w);
            }
        });
        assert_eq!(wins, [1001]);
    }

    fn map(pairs: Vec<(&str, Value)>) -> Value {
        Value::Map(pairs.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    #[test]
    fn decodes_styled_chunks() {
        let v = Value::Array(vec![
            Value::Array(vec!["fn ".into(), "Keyword".into()]),
            Value::Array(vec![
                "main".into(),
                "gui.match".into(),
                map(vec![("mono", true.into())]),
            ]),
            Value::Array(vec![
                "old".into(),
                Value::Nil,
                map(vec![("strike", true.into())]),
            ]),
        ]);
        let spans = decode_spans(Some(&v));
        assert_eq!(spans.len(), 3);
        assert!(!spans[0].mono && !spans[0].strike);
        assert_eq!(spans[1].hl.as_deref(), Some("gui.match"));
        assert!(spans[1].mono && !spans[1].strike);
        assert_eq!(spans[2].hl, None);
        assert!(spans[2].strike && !spans[2].mono);
        assert_eq!(spans_text(&spans), "fn mainold");

        let input = Element::decode(&map(vec![
            ("t", "input".into()),
            ("key", "k".into()),
            ("mono", true.into()),
        ]));
        assert!(matches!(
            input,
            Element::Input {
                mono: true,
                clear_on_submit: true,
                ..
            }
        ));
        let keep = Element::decode(&map(vec![
            ("t", "input".into()),
            ("key", "k".into()),
            ("clear_on_submit", false.into()),
        ]));
        assert!(matches!(
            keep,
            Element::Input {
                clear_on_submit: false,
                ..
            }
        ));
    }

    fn handler(id: u64) -> Value {
        map(vec![("$fn", id.into())])
    }

    fn chunks(parts: &[(&str, Option<&str>)]) -> Value {
        Value::Array(
            parts
                .iter()
                .map(|(t, hl)| {
                    let mut c = vec![Value::from(*t)];
                    if let Some(hl) = hl {
                        c.push((*hl).into());
                    }
                    Value::Array(c)
                })
                .collect(),
        )
    }

    #[test]
    fn decodes_a_widget_registration() {
        let op = map(vec![
            ("op", "widget".into()),
            ("id", "git".into()),
            ("title", chunks(&[("Git", None)])),
            ("icon", "\u{e702}".into()),
            ("keys", Value::Array(vec!["<CR>".into(), "s".into()])),
            ("key_descs", Value::Map(vec![("s".into(), "Stage".into())])),
        ]);
        let Some(Op::Widget(w)) = Op::decode(&op) else {
            panic!("not a widget op");
        };
        assert_eq!(w.id, "git");
        assert_eq!(spans_text(&w.title), "Git");
        assert_eq!(w.keys, ["<CR>", "s"]);
        assert_eq!(w.key_descs, [("s".to_string(), "Stage".to_string())]);
    }

    #[test]
    fn decodes_an_element_tree() {
        let tree = map(vec![
            ("t", "col".into()),
            ("gap", 4.into()),
            (
                "c",
                Value::Array(vec![
                    map(vec![
                        ("t", "text".into()),
                        (
                            "text",
                            chunks(&[("M ", Some("DiffChange")), ("a.rs", None)]),
                        ),
                    ]),
                    map(vec![
                        ("t", "button".into()),
                        ("label", chunks(&[("Commit", None)])),
                        ("on_click", handler(7)),
                    ]),
                    map(vec![("t", "fancy-new-thing".into())]),
                ]),
            ),
        ]);
        let Element::Col(col) = Element::decode(&tree) else {
            panic!("not a column");
        };
        assert_eq!(col.gap, 4.);
        assert_eq!(
            col.children[0],
            Element::Text {
                spans: vec![Span::styled("M ", "DiffChange"), Span::plain("a.rs")],
                wrap: true,
                grow: false,
                mono: false,
                small: false,
                align: Align::Start,
                tooltip: None,
            }
        );
        assert!(matches!(
            col.children[1],
            Element::Button {
                on_click: Some(7),
                ..
            }
        ));
        assert_eq!(col.children[2], Element::Unknown("fancy-new-thing".into()));
    }

    #[test]
    fn a_button_given_pressed_is_a_toggle() {
        let button = |pressed: Option<bool>| {
            let mut props = vec![("t", "button".into())];
            if let Some(p) = pressed {
                props.push(("pressed", p.into()));
            }
            Element::decode(&map(props))
        };
        for (pressed, on, toggle) in [
            (None, false, false),
            (Some(false), false, true),
            (Some(true), true, true),
        ] {
            let Element::Button {
                pressed: p,
                toggle: t,
                ..
            } = button(pressed)
            else {
                panic!("not a button");
            };
            assert_eq!((p, t), (on, toggle), "pressed = {pressed:?}");
        }
    }

    #[test]
    fn theme_applies_reverse() {
        let op = map(vec![
            ("op", "theme".into()),
            (
                "groups",
                map(vec![(
                    "Search",
                    map(vec![
                        ("fg", 0x111111.into()),
                        ("bg", 0xeeeeee.into()),
                        ("reverse", true.into()),
                    ]),
                )]),
            ),
        ]);
        let Some(Op::Theme(t)) = Op::decode(&op) else {
            panic!()
        };
        assert_eq!(t["Search"].fg, Some(0xeeeeee));
        assert_eq!(t["Search"].bg, Some(0x111111));
    }

    #[test]
    fn bad_ops_are_skipped_not_fatal() {
        assert_eq!(Op::decode(&map(vec![("op", "widget".into())])), None);
        assert_eq!(
            Op::decode(&map(vec![
                ("op", "dock".into()),
                ("side", "up".into()),
                ("action", "toggle".into())
            ])),
            None
        );
        assert_eq!(
            Op::decode(&map(vec![("op", "later".into())])),
            Some(Op::Unknown("later".into()))
        );
    }

    #[test]
    fn chunks_can_be_icons_and_dots() {
        let v = Value::Array(vec![
            Value::Array(vec!["2".into(), "gui.muted".into()]),
            map(vec![("icon", "star".into()), ("hl", "gui.warn".into())]),
            map(vec![("dot", true.into()), ("hl", "gui.ok".into())]),
            map(vec![("nonsense", true.into())]),
        ]);
        let spans = decode_spans(Some(&v));
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[1].icon.as_deref(), Some("star"));
        assert!(spans[2].dot && spans[2].is_symbol());
        assert_eq!(spans_text(&spans), "2");
    }

    #[test]
    fn decodes_selects_logs_and_toggle_buttons() {
        let tree = map(vec![
            ("t", "row".into()),
            ("wrap", true.into()),
            (
                "c",
                Value::Array(vec![
                    map(vec![
                        ("t", "select".into()),
                        ("value", 2.into()),
                        ("segmented", true.into()),
                        (
                            "items",
                            Value::Array(vec![
                                map(vec![
                                    ("value", 1.into()),
                                    ("label", chunks(&[("One", None)])),
                                ]),
                                map(vec![("value", 2.into())]),
                            ]),
                        ),
                        ("on_change", handler(3)),
                    ]),
                    map(vec![
                        ("t", "button".into()),
                        ("pressed", true.into()),
                        ("key", "t".into()),
                        ("show_key", true.into()),
                    ]),
                    map(vec![("t", "log".into()), ("model", 4.into())]),
                ]),
            ),
        ]);
        let Element::Row(row) = Element::decode(&tree) else {
            panic!()
        };
        assert!(row.wrap);
        let Element::Select {
            items,
            value,
            segmented,
            on_change,
            ..
        } = &row.children[0]
        else {
            panic!()
        };
        assert_eq!(value.as_deref(), Some("2"));
        assert!(segmented);
        assert_eq!(*on_change, Some(3));
        assert_eq!(spans_text(&items[1].label), "2");
        assert!(matches!(
            &row.children[1],
            Element::Button { pressed: true, key: Some(k), show_key: true, .. } if k == "t"
        ));
        assert!(matches!(
            row.children[2],
            Element::Log {
                model: 4,
                follow: true,
                grow: true,
                ..
            }
        ));
    }

    #[test]
    fn decodes_row_actions_notices_and_chunk_tooltips() {
        let list = map(vec![
            ("t", "tree".into()),
            ("model", 1.into()),
            (
                "row_actions",
                Value::Array(vec![map(vec![
                    ("id", "test".into()),
                    ("icon", "play".into()),
                    ("label", chunks(&[("Test", None)])),
                    ("key", "t".into()),
                    ("on_click", handler(5)),
                ])]),
            ),
        ]);
        let Element::List { row_actions, .. } = Element::decode(&list) else {
            panic!()
        };
        assert_eq!(row_actions[0].id.as_deref(), Some("test"));
        assert_eq!(row_actions[0].on_click, Some(5));
        assert_eq!(row_actions[0].key.as_deref(), Some("t"));

        let op = map(vec![
            ("op", "notify".into()),
            ("id", 7.into()),
            ("text", "Part 1 passed".into()),
            (
                "actions",
                Value::Array(vec![map(vec![
                    ("label", chunks(&[("Scaffold", None)])),
                    ("on_click", handler(2)),
                ])]),
            ),
        ]);
        let Some(Op::Notify(n)) = Op::decode(&op) else {
            panic!()
        };
        assert_eq!((n.id, n.level, n.timeout), (7, 2, None));
        assert_eq!(n.text, "Part 1 passed");
        assert_eq!(n.actions[0].on_click, Some(2));
        let op = map(vec![("op", "unnotify".into()), ("id", 7.into())]);
        assert!(matches!(Op::decode(&op), Some(Op::Unnotify(7))));

        let badge = Value::Array(vec![map(vec![
            ("dot", true.into()),
            ("hl", "gui.ok".into()),
            ("tooltip", "Part 1: passed".into()),
        ])]);
        let spans = decode_spans(Some(&badge));
        assert!(spans[0].dot);
        assert_eq!(spans[0].tooltip.as_deref(), Some("Part 1: passed"));
    }

    #[test]
    fn plain_string_text_is_one_span() {
        assert_eq!(
            decode_spans(Some(&Value::from("hi"))),
            vec![Span::plain("hi")]
        );
    }

    #[test]
    fn decodes_splits_fitted_lists_and_stretched_rows() {
        let list = |extra: Vec<(&str, Value)>| {
            let mut pairs = vec![("t", "list".into()), ("model", 3.into())];
            pairs.extend(extra);
            map(pairs)
        };
        let tree = map(vec![
            ("t", "split".into()),
            ("id", "main".into()),
            ("ratio", 0.3.into()),
            ("vertical", false.into()),
            (
                "c",
                Value::Array(vec![
                    list(vec![("max_rows", 5.into())]),
                    map(vec![
                        ("t", "row".into()),
                        ("align", "stretch".into()),
                        ("c", Value::Array(vec![list(vec![])])),
                    ]),
                ]),
            ),
        ]);
        let Element::Split {
            id,
            ratio,
            layout,
            min_width,
            min_size,
            body,
        } = Element::decode(&tree)
        else {
            panic!()
        };
        assert_eq!(id, "main");
        assert!((ratio - 0.3).abs() < 1e-6);
        assert_eq!(layout, TabsLayout::Horizontal);
        assert_eq!((min_width, min_size), (560., 120.));
        assert!(matches!(
            body.children[0],
            Element::List {
                max_rows: Some(5),
                grow: true,
                ..
            }
        ));
        let Element::Row(row) = &body.children[1] else {
            panic!()
        };
        assert_eq!(row.align, Align::Stretch);
        assert!(matches!(
            row.children[0],
            Element::List { max_rows: None, .. }
        ));
        // Defaults, and a ratio out of range.
        let Element::Split {
            ratio, layout, id, ..
        } = Element::decode(&map(vec![("t", "split".into()), ("ratio", 3.into())]))
        else {
            panic!()
        };
        assert_eq!((ratio, layout, id.as_str()), (0.95, TabsLayout::Auto, ""));
        let decode = |v| match Element::decode(&list(vec![("max_rows", v)])) {
            Element::List { max_rows, .. } => max_rows,
            _ => panic!(),
        };
        assert_eq!(decode(0.into()), Some(1));
        assert_eq!(decode(4.0.into()), Some(4));
    }

    #[test]
    fn decodes_markdown_scrolling_and_busy_status_items() {
        let md = map(vec![
            ("t", "markdown".into()),
            ("model", 2.into()),
            ("scroll", true.into()),
            ("scroll_to_line", 12.into()),
            ("scroll_token", 3.into()),
            ("base", "/notes/".into()),
            ("on_link", map(vec![("$fn", 7.into())])),
        ]);
        assert_eq!(
            Element::decode(&md),
            Element::Markdown {
                model: 2,
                grow: false,
                scroll: true,
                scroll_to_line: Some(12),
                scroll_token: Some(3),
                base: Some("/notes/".into()),
                on_link: Some(7),
            }
        );
        let op = map(vec![
            ("op", "status".into()),
            ("id", "build".into()),
            ("icon", "hammer".into()),
            ("busy", true.into()),
        ]);
        let Some(Op::Status(s)) = Op::decode(&op) else {
            panic!()
        };
        assert!(s.busy);
        let op = map(vec![("op", "status".into()), ("id", "build".into())]);
        let Some(Op::Status(s)) = Op::decode(&op) else {
            panic!()
        };
        assert!(!s.busy);
    }
}
