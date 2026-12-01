//! Decoding of Neovim's `redraw` notification into typed UI events.
//!
//! Covers the events emitted with `ext_linegrid`, `ext_multigrid` and `ext_hlstate`
//! enabled (see `:help ui-linegrid`, `:help ui-multigrid`, `:help ui-hlstate`).
//! Events this module doesn't model yet come through as [`RedrawEvent::Unknown`]
//! so callers can log them, and newer optional trailing arguments are tolerated.

use rmpv::Value;

/// Grid identifier. Grid 1 is the global grid; with `ext_multigrid` each window
/// gets its own grid.
pub type GridId = u64;
/// Highlight attribute id, as defined by `hl_attr_define`. 0 is the default.
pub type HlId = u64;

/// A Neovim object handle (window, buffer or tabpage), sent as a msgpack ext value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Handle(pub i64);

/// One cell run from a `grid_line` event.
#[derive(Debug, Clone, PartialEq)]
pub struct GridLineCell {
    pub text: smol_str::SmolStr,
    /// Already resolved: when Neovim omits the id the previous cell's id is used.
    pub hl_id: HlId,
    pub repeat: u64,
}

/// RGB highlight attributes from `hl_attr_define`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HlAttrs {
    pub foreground: Option<u32>,
    pub background: Option<u32>,
    pub special: Option<u32>,
    pub reverse: bool,
    pub italic: bool,
    pub bold: bool,
    pub strikethrough: bool,
    pub underline: bool,
    pub undercurl: bool,
    pub underdouble: bool,
    pub underdotted: bool,
    pub underdashed: bool,
    pub altfont: bool,
    /// 0 (opaque) to 100 (fully transparent).
    pub blend: Option<u8>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Horizontal,
    Vertical,
}

/// One entry of `mode_info_set`, describing the cursor in a given mode.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModeInfo {
    pub name: String,
    pub short_name: String,
    pub cursor_shape: Option<CursorShape>,
    /// Percentage of the cell the cursor occupies for horizontal/vertical shapes.
    pub cell_percentage: Option<u64>,
    pub blinkwait: Option<u64>,
    pub blinkon: Option<u64>,
    pub blinkoff: Option<u64>,
    pub attr_id: Option<HlId>,
    pub attr_id_lm: Option<HlId>,
}

/// A run of text in one highlight, as used by the cmdline and message events.
#[derive(Debug, Clone, PartialEq)]
pub struct StyledChunk {
    /// Highlight attribute id (as from `hl_attr_define`).
    pub hl: HlId,
    pub text: String,
}

/// One line of highlighted chunks.
pub type StyledText = Vec<StyledChunk>;

/// Plain text of styled chunks.
pub fn styled_plain(text: &[StyledChunk]) -> String {
    text.iter().map(|c| c.text.as_str()).collect()
}

/// One `popupmenu_show` item.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PopupmenuItem {
    pub word: String,
    pub kind: String,
    pub menu: String,
    pub info: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TabInfo {
    pub tab: Handle,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BufferInfo {
    pub buffer: Handle,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RedrawEvent {
    // Global events.
    ModeInfoSet {
        cursor_style_enabled: bool,
        modes: Vec<ModeInfo>,
    },
    OptionSet {
        name: String,
        value: Value,
    },
    Chdir {
        path: String,
    },
    ModeChange {
        mode: String,
        mode_idx: u64,
    },
    MouseOn,
    MouseOff,
    BusyStart,
    BusyStop,
    Suspend,
    /// `:restart` started a new Neovim at `listen_addr`; this one is about
    /// to exit. Attach to the new one once our channel closes.
    Restart {
        listen_addr: String,
    },
    /// `:connect`: Neovim detached us; attach to `server_addr` instead.
    Connect {
        server_addr: String,
    },
    UpdateMenu,
    Bell,
    VisualBell,
    /// The end of a batch of updates; the UI should render now.
    Flush,
    SetTitle {
        title: String,
    },
    SetIcon {
        icon: String,
    },

    // Grid events (ext_linegrid).
    GridResize {
        grid: GridId,
        width: u64,
        height: u64,
    },
    DefaultColorsSet {
        fg: Option<u32>,
        bg: Option<u32>,
        sp: Option<u32>,
    },
    HlAttrDefine {
        id: HlId,
        attrs: HlAttrs,
        info: Vec<Value>,
    },
    HlGroupSet {
        name: String,
        id: HlId,
    },
    GridLine {
        grid: GridId,
        row: u64,
        col_start: u64,
        cells: Vec<GridLineCell>,
        wrap: bool,
    },
    GridClear {
        grid: GridId,
    },
    GridDestroy {
        grid: GridId,
    },
    GridCursorGoto {
        grid: GridId,
        row: u64,
        col: u64,
    },
    /// Scroll the region `[top, bot) x [left, right)` by `rows` (positive is up).
    GridScroll {
        grid: GridId,
        top: u64,
        bot: u64,
        left: u64,
        right: u64,
        rows: i64,
        cols: i64,
    },

    // Window events (ext_multigrid).
    WinPos {
        grid: GridId,
        win: Handle,
        start_row: u64,
        start_col: u64,
        width: u64,
        height: u64,
    },
    WinFloatPos {
        grid: GridId,
        win: Handle,
        anchor: String,
        anchor_grid: GridId,
        anchor_row: f64,
        anchor_col: f64,
        mouse_enabled: bool,
        zindex: u64,
        /// Neovim's stacking order among floats: between floats with the same
        /// z-index, a higher one is drawn on top.
        compindex: u64,
        /// Where Neovim placed the float on the global grid, after clamping it
        /// to the screen.
        screen_pos: (u64, u64),
    },
    WinExternalPos {
        grid: GridId,
        win: Handle,
    },
    WinHide {
        grid: GridId,
    },
    WinClose {
        grid: GridId,
    },
    MsgSetPos {
        grid: GridId,
        row: u64,
        scrolled: bool,
        sep_char: String,
    },
    WinViewport {
        grid: GridId,
        win: Handle,
        topline: u64,
        botline: u64,
        curline: u64,
        curcol: u64,
        line_count: u64,
        scroll_delta: i64,
    },
    WinViewportMargins {
        grid: GridId,
        win: Handle,
        top: u64,
        bottom: u64,
        left: u64,
        right: u64,
    },
    WinExtmark {
        grid: GridId,
        win: Handle,
        ns_id: i64,
        mark_id: i64,
        row: u64,
        col: u64,
    },

    // Command line (ext_cmdline).
    CmdlineShow {
        content: StyledText,
        pos: u64,
        firstc: String,
        prompt: String,
        indent: u64,
        level: u64,
    },
    CmdlinePos {
        pos: u64,
        level: u64,
    },
    CmdlineSpecialChar {
        c: String,
        shift: bool,
        level: u64,
    },
    CmdlineHide {
        level: u64,
        abort: bool,
    },
    CmdlineBlockShow {
        lines: Vec<StyledText>,
    },
    CmdlineBlockAppend {
        line: StyledText,
    },
    CmdlineBlockHide,

    // Completion menu (ext_popupmenu).
    PopupmenuShow {
        items: Vec<PopupmenuItem>,
        /// -1 when nothing is selected.
        selected: i64,
        row: u64,
        col: u64,
        /// -1 when anchored to the external cmdline; `col` is then a byte offset.
        grid: i64,
    },
    PopupmenuSelect {
        selected: i64,
    },
    PopupmenuHide,

    // Messages (ext_messages).
    MsgShow {
        kind: String,
        content: StyledText,
        replace_last: bool,
        history: bool,
        append: bool,
        id: Option<Value>,
        /// What caused it: "typed_cmd" for a command typed on the command
        /// line, else "".
        trigger: String,
    },
    MsgClear,
    MsgShowmode {
        content: StyledText,
    },
    MsgShowcmd {
        content: StyledText,
    },
    MsgRuler {
        content: StyledText,
    },
    MsgHistoryShow {
        entries: Vec<(String, StyledText)>,
        prev_cmd: bool,
    },

    // Tabline (ext_tabline).
    TablineUpdate {
        current_tab: Handle,
        tabs: Vec<TabInfo>,
        current_buffer: Option<Handle>,
        buffers: Vec<BufferInfo>,
    },

    /// An event we don't decode yet. `args` holds each invocation's argument list.
    Unknown {
        name: String,
        args: Vec<Value>,
    },
}

#[derive(Debug, thiserror::Error)]
#[error("malformed `{event}` event: {reason}")]
pub struct DecodeError {
    pub event: String,
    pub reason: String,
}

/// Decode the params of one `redraw` notification.
///
/// Each param is `[event_name, args...]` where every `args` is one invocation of that
/// event. Malformed invocations are logged and skipped rather than failing the batch,
/// so one surprise from a newer Neovim can't freeze the UI.
pub fn decode_redraw(params: &[Value]) -> Vec<RedrawEvent> {
    let mut events = Vec::new();
    for batch in params {
        let Some(batch) = batch.as_array() else {
            log::warn!("redraw: batch is not an array: {batch}");
            continue;
        };
        let Some(name) = batch.first().and_then(Value::as_str) else {
            log::warn!("redraw: batch has no event name");
            continue;
        };
        for invocation in &batch[1..] {
            let args = invocation.as_array().map(Vec::as_slice).unwrap_or(&[]);
            match decode_event(name, args) {
                Ok(event) => events.push(event),
                Err(err) => log::warn!("redraw: {err}"),
            }
        }
    }
    events
}

fn decode_event(name: &str, args: &[Value]) -> Result<RedrawEvent, DecodeError> {
    let mut a = Args {
        event: name,
        args,
        pos: 0,
    };
    use RedrawEvent as E;
    let event = match name {
        "mode_info_set" => E::ModeInfoSet {
            cursor_style_enabled: a.bool()?,
            modes: a.array()?.iter().map(decode_mode_info).collect(),
        },
        "option_set" => E::OptionSet {
            name: a.string()?,
            value: a.value()?.clone(),
        },
        "chdir" => E::Chdir { path: a.string()? },
        "mode_change" => E::ModeChange {
            mode: a.string()?,
            mode_idx: a.u64()?,
        },
        "mouse_on" => E::MouseOn,
        "mouse_off" => E::MouseOff,
        "busy_start" => E::BusyStart,
        "busy_stop" => E::BusyStop,
        "suspend" => E::Suspend,
        "restart" => E::Restart {
            listen_addr: a.string()?,
        },
        "connect" => E::Connect {
            server_addr: a.string()?,
        },
        "update_menu" => E::UpdateMenu,
        "bell" => E::Bell,
        "visual_bell" => E::VisualBell,
        "flush" => E::Flush,
        "set_title" => E::SetTitle { title: a.string()? },
        "set_icon" => E::SetIcon { icon: a.string()? },

        "grid_resize" => E::GridResize {
            grid: a.u64()?,
            width: a.u64()?,
            height: a.u64()?,
        },
        "default_colors_set" => E::DefaultColorsSet {
            fg: a.color()?,
            bg: a.color()?,
            sp: a.color()?,
        },
        "hl_attr_define" => {
            let id = a.u64()?;
            let attrs = decode_hl_attrs(a.value()?);
            let _cterm = a.value()?;
            let info = a
                .opt_value()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            E::HlAttrDefine { id, attrs, info }
        }
        "hl_group_set" => E::HlGroupSet {
            name: a.string()?,
            id: a.u64()?,
        },
        "grid_line" => {
            let grid = a.u64()?;
            let row = a.u64()?;
            let col_start = a.u64()?;
            let raw_cells = a.array()?;
            let cells = decode_cells(&a, raw_cells)?;
            let wrap = a.opt_value().and_then(|v| v.as_bool()).unwrap_or(false);
            E::GridLine {
                grid,
                row,
                col_start,
                cells,
                wrap,
            }
        }
        "grid_clear" => E::GridClear { grid: a.u64()? },
        "grid_destroy" => E::GridDestroy { grid: a.u64()? },
        "grid_cursor_goto" => E::GridCursorGoto {
            grid: a.u64()?,
            row: a.u64()?,
            col: a.u64()?,
        },
        "grid_scroll" => E::GridScroll {
            grid: a.u64()?,
            top: a.u64()?,
            bot: a.u64()?,
            left: a.u64()?,
            right: a.u64()?,
            rows: a.i64()?,
            cols: a.i64()?,
        },

        "win_pos" => E::WinPos {
            grid: a.u64()?,
            win: a.handle()?,
            start_row: a.u64()?,
            start_col: a.u64()?,
            width: a.u64()?,
            height: a.u64()?,
        },
        "win_float_pos" => E::WinFloatPos {
            grid: a.u64()?,
            win: a.handle()?,
            anchor: a.string()?,
            anchor_grid: a.u64()?,
            anchor_row: a.f64()?,
            anchor_col: a.f64()?,
            mouse_enabled: a.bool()?,
            zindex: a.u64()?,
            compindex: a.u64()?,
            screen_pos: (a.u64()?, a.u64()?),
        },
        "win_external_pos" => E::WinExternalPos {
            grid: a.u64()?,
            win: a.handle()?,
        },
        "win_hide" => E::WinHide { grid: a.u64()? },
        "win_close" => E::WinClose { grid: a.u64()? },
        "msg_set_pos" => E::MsgSetPos {
            grid: a.u64()?,
            row: a.u64()?,
            scrolled: a.bool()?,
            sep_char: a.string()?,
        },
        "win_viewport" => E::WinViewport {
            grid: a.u64()?,
            win: a.handle()?,
            topline: a.u64()?,
            botline: a.u64()?,
            curline: a.u64()?,
            curcol: a.u64()?,
            line_count: a.u64()?,
            scroll_delta: a.opt_value().and_then(|v| v.as_i64()).unwrap_or(0),
        },
        "win_viewport_margins" => E::WinViewportMargins {
            grid: a.u64()?,
            win: a.handle()?,
            top: a.u64()?,
            bottom: a.u64()?,
            left: a.u64()?,
            right: a.u64()?,
        },
        "win_extmark" => E::WinExtmark {
            grid: a.u64()?,
            win: a.handle()?,
            ns_id: a.i64()?,
            mark_id: a.i64()?,
            row: a.u64()?,
            col: a.u64()?,
        },

        "cmdline_show" => E::CmdlineShow {
            content: decode_styled(name, a.clone_value()?)?,
            pos: a.u64()?,
            firstc: a.string()?,
            prompt: a.string()?,
            indent: a.u64()?,
            level: a.u64()?,
        },
        "cmdline_pos" => E::CmdlinePos {
            pos: a.u64()?,
            level: a.u64()?,
        },
        "cmdline_special_char" => E::CmdlineSpecialChar {
            c: a.string()?,
            shift: a.bool()?,
            level: a.u64()?,
        },
        "cmdline_hide" => E::CmdlineHide {
            level: a.u64()?,
            abort: a.opt_value().and_then(Value::as_bool).unwrap_or(false),
        },
        "cmdline_block_show" => {
            let raw = a.array()?;
            let lines = raw
                .iter()
                .map(|l| decode_styled(name, l))
                .collect::<Result<_, _>>()?;
            E::CmdlineBlockShow { lines }
        }
        "cmdline_block_append" => E::CmdlineBlockAppend {
            line: decode_styled(name, a.clone_value()?)?,
        },
        "cmdline_block_hide" => E::CmdlineBlockHide,

        "popupmenu_show" => {
            let raw = a.array()?;
            let items = raw
                .iter()
                .map(|item| {
                    let parts = item.as_array().map(Vec::as_slice).unwrap_or(&[]);
                    let field = |i: usize| {
                        parts
                            .get(i)
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned()
                    };
                    PopupmenuItem {
                        word: field(0),
                        kind: field(1),
                        menu: field(2),
                        info: field(3),
                    }
                })
                .collect();
            E::PopupmenuShow {
                items,
                selected: a.i64()?,
                row: a.u64()?,
                col: a.u64()?,
                grid: a.i64()?,
            }
        }
        "popupmenu_select" => E::PopupmenuSelect { selected: a.i64()? },
        "popupmenu_hide" => E::PopupmenuHide,

        "msg_show" => E::MsgShow {
            kind: a.string()?,
            content: decode_styled(name, a.clone_value()?)?,
            replace_last: a.bool()?,
            history: a.opt_value().and_then(Value::as_bool).unwrap_or(false),
            append: a.opt_value().and_then(Value::as_bool).unwrap_or(false),
            id: a.opt_value().filter(|v| !v.is_nil()).cloned(),
            trigger: a
                .opt_value()
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        },
        "msg_clear" => E::MsgClear,
        "msg_showmode" => E::MsgShowmode {
            content: decode_styled(name, a.clone_value()?)?,
        },
        "msg_showcmd" => E::MsgShowcmd {
            content: decode_styled(name, a.clone_value()?)?,
        },
        "msg_ruler" => E::MsgRuler {
            content: decode_styled(name, a.clone_value()?)?,
        },
        "msg_history_show" => {
            let raw = a.array()?;
            let entries = raw
                .iter()
                .map(|entry| {
                    let parts = entry.as_array().map(Vec::as_slice).unwrap_or(&[]);
                    let kind = parts
                        .first()
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let content = match parts.get(1) {
                        Some(c) => decode_styled(name, c)?,
                        None => Vec::new(),
                    };
                    Ok((kind, content))
                })
                .collect::<Result<_, DecodeError>>()?;
            E::MsgHistoryShow {
                entries,
                prev_cmd: a.opt_value().and_then(Value::as_bool).unwrap_or(false),
            }
        }

        "tabline_update" => {
            let current_tab = a.handle()?;
            let tabs = a
                .array()?
                .iter()
                .filter_map(|t| {
                    let mut tab = None;
                    let mut name = String::new();
                    for (k, v) in map_entries(t) {
                        match k {
                            "tab" => tab = decode_handle(v),
                            "name" => name = v.as_str().unwrap_or_default().to_owned(),
                            _ => {}
                        }
                    }
                    Some(TabInfo { tab: tab?, name })
                })
                .collect();
            let current_buffer = a.opt_value().and_then(decode_handle);
            let buffers = a
                .opt_value()
                .and_then(Value::as_array)
                .map(|bufs| {
                    bufs.iter()
                        .filter_map(|b| {
                            let mut buffer = None;
                            let mut name = String::new();
                            for (k, v) in map_entries(b) {
                                match k {
                                    "buffer" => buffer = decode_handle(v),
                                    "name" => name = v.as_str().unwrap_or_default().to_owned(),
                                    _ => {}
                                }
                            }
                            Some(BufferInfo {
                                buffer: buffer?,
                                name,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            E::TablineUpdate {
                current_tab,
                tabs,
                current_buffer,
                buffers,
            }
        }

        _ => E::Unknown {
            name: name.to_owned(),
            args: args.to_vec(),
        },
    };
    Ok(event)
}

fn decode_cells(a: &Args, raw: &[Value]) -> Result<Vec<GridLineCell>, DecodeError> {
    let mut cells = Vec::with_capacity(raw.len());
    let mut hl_id: HlId = 0;
    for cell in raw {
        let parts = cell
            .as_array()
            .ok_or_else(|| a.err("cell is not an array"))?;
        let text = parts
            .first()
            .and_then(Value::as_str)
            .ok_or_else(|| a.err("cell has no text"))?
            .into();
        if let Some(id) = parts.get(1) {
            hl_id = id
                .as_u64()
                .ok_or_else(|| a.err("cell hl_id is not an integer"))?;
        }
        let repeat = parts.get(2).and_then(Value::as_u64).unwrap_or(1);
        cells.push(GridLineCell {
            text,
            hl_id,
            repeat,
        });
    }
    Ok(cells)
}

/// Decode `[[attr, text, hl_id], ...]` chunks. `attr` is an attribute id with
/// `ext_linegrid`; older-style attribute dicts are treated as the default.
fn decode_styled(event: &str, value: &Value) -> Result<StyledText, DecodeError> {
    let err = |reason: &str| DecodeError {
        event: event.to_owned(),
        reason: reason.to_owned(),
    };
    let chunks = value
        .as_array()
        .ok_or_else(|| err("styled text is not an array"))?;
    chunks
        .iter()
        .map(|chunk| {
            let parts = chunk
                .as_array()
                .ok_or_else(|| err("chunk is not an array"))?;
            let hl = parts.first().and_then(Value::as_u64).unwrap_or(0);
            let text = match parts.get(1) {
                Some(Value::String(s)) => match s.as_str() {
                    Some(s) => s.to_owned(),
                    None => String::from_utf8_lossy(s.as_bytes()).into_owned(),
                },
                _ => return Err(err("chunk has no text")),
            };
            Ok(StyledChunk { hl, text })
        })
        .collect()
}

fn map_entries(value: &Value) -> impl Iterator<Item = (&str, &Value)> {
    value
        .as_map()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.as_str()?, v)))
}

fn decode_hl_attrs(value: &Value) -> HlAttrs {
    let mut attrs = HlAttrs::default();
    for (key, v) in map_entries(value) {
        let flag = v.as_bool().unwrap_or(false);
        match key {
            "foreground" => attrs.foreground = v.as_u64().map(|c| c as u32),
            "background" => attrs.background = v.as_u64().map(|c| c as u32),
            "special" => attrs.special = v.as_u64().map(|c| c as u32),
            "reverse" => attrs.reverse = flag,
            "italic" => attrs.italic = flag,
            "bold" => attrs.bold = flag,
            "strikethrough" => attrs.strikethrough = flag,
            "underline" => attrs.underline = flag,
            "undercurl" => attrs.undercurl = flag,
            "underdouble" => attrs.underdouble = flag,
            "underdotted" => attrs.underdotted = flag,
            "underdashed" => attrs.underdashed = flag,
            "altfont" => attrs.altfont = flag,
            "blend" => attrs.blend = v.as_u64().map(|b| b.min(100) as u8),
            "url" => attrs.url = v.as_str().map(str::to_owned),
            _ => {}
        }
    }
    attrs
}

fn decode_mode_info(value: &Value) -> ModeInfo {
    let mut info = ModeInfo::default();
    for (key, v) in map_entries(value) {
        match key {
            "name" => info.name = v.as_str().unwrap_or_default().to_owned(),
            "short_name" => info.short_name = v.as_str().unwrap_or_default().to_owned(),
            "cursor_shape" => {
                info.cursor_shape = match v.as_str() {
                    Some("block") => Some(CursorShape::Block),
                    Some("horizontal") => Some(CursorShape::Horizontal),
                    Some("vertical") => Some(CursorShape::Vertical),
                    _ => None,
                }
            }
            "cell_percentage" => info.cell_percentage = v.as_u64(),
            "blinkwait" => info.blinkwait = v.as_u64(),
            "blinkon" => info.blinkon = v.as_u64(),
            "blinkoff" => info.blinkoff = v.as_u64(),
            "attr_id" => info.attr_id = v.as_u64(),
            "attr_id_lm" => info.attr_id_lm = v.as_u64(),
            _ => {}
        }
    }
    info
}

/// Sequential reader over one event invocation's arguments.
struct Args<'a> {
    event: &'a str,
    args: &'a [Value],
    pos: usize,
}

impl<'a> Args<'a> {
    fn err(&self, reason: impl Into<String>) -> DecodeError {
        DecodeError {
            event: self.event.to_owned(),
            reason: reason.into(),
        }
    }

    /// The next argument, without tying it to a mutable borrow of `self`.
    fn clone_value(&mut self) -> Result<&'a Value, DecodeError> {
        self.value()
    }

    fn value(&mut self) -> Result<&'a Value, DecodeError> {
        let v = self
            .args
            .get(self.pos)
            .ok_or_else(|| self.err(format!("missing argument {}", self.pos)))?;
        self.pos += 1;
        Ok(v)
    }

    /// An optional trailing argument, added in a later Neovim version.
    fn opt_value(&mut self) -> Option<&'a Value> {
        let v = self.args.get(self.pos)?;
        self.pos += 1;
        Some(v)
    }

    fn u64(&mut self) -> Result<u64, DecodeError> {
        let pos = self.pos;
        self.value()?
            .as_u64()
            .ok_or_else(|| self.err(format!("argument {pos} is not an unsigned integer")))
    }

    fn i64(&mut self) -> Result<i64, DecodeError> {
        let pos = self.pos;
        self.value()?
            .as_i64()
            .ok_or_else(|| self.err(format!("argument {pos} is not an integer")))
    }

    fn f64(&mut self) -> Result<f64, DecodeError> {
        let pos = self.pos;
        let v = self.value()?;
        v.as_f64()
            .or_else(|| v.as_i64().map(|i| i as f64))
            .ok_or_else(|| self.err(format!("argument {pos} is not a number")))
    }

    fn bool(&mut self) -> Result<bool, DecodeError> {
        let pos = self.pos;
        self.value()?
            .as_bool()
            .ok_or_else(|| self.err(format!("argument {pos} is not a boolean")))
    }

    fn string(&mut self) -> Result<String, DecodeError> {
        let pos = self.pos;
        let v = self.value()?;
        // Neovim strings are usually valid UTF-8, but fall back to lossy decoding
        // rather than dropping the event.
        match v {
            Value::String(s) => Ok(match s.as_str() {
                Some(s) => s.to_owned(),
                None => String::from_utf8_lossy(s.as_bytes()).into_owned(),
            }),
            Value::Binary(b) => Ok(String::from_utf8_lossy(b).into_owned()),
            _ => Err(self.err(format!("argument {pos} is not a string"))),
        }
    }

    fn array(&mut self) -> Result<&'a [Value], DecodeError> {
        let pos = self.pos;
        self.value()?
            .as_array()
            .map(Vec::as_slice)
            .ok_or_else(|| self.err(format!("argument {pos} is not an array")))
    }

    /// RGB colors use -1 (or are absent) for "not set".
    fn color(&mut self) -> Result<Option<u32>, DecodeError> {
        let pos = self.pos;
        let v = self
            .value()?
            .as_i64()
            .ok_or_else(|| self.err(format!("argument {pos} is not a color")))?;
        Ok((v >= 0).then_some(v as u32))
    }

    fn handle(&mut self) -> Result<Handle, DecodeError> {
        let pos = self.pos;
        decode_handle(self.value()?)
            .ok_or_else(|| self.err(format!("argument {pos} is not an object handle")))
    }
}

/// Object handles are msgpack ext values whose payload is a msgpack integer.
/// Older or test inputs may send a bare integer; accept that too.
pub fn decode_handle(value: &Value) -> Option<Handle> {
    match value {
        Value::Ext(_, data) => rmpv::decode::read_value(&mut data.as_slice())
            .ok()?
            .as_i64()
            .map(Handle),
        other => other.as_i64().map(Handle),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(json_like: Vec<Value>) -> Value {
        Value::Array(json_like)
    }

    #[test]
    fn grid_line_resolves_omitted_hl_ids_and_repeats() {
        let params = vec![v(vec![
            "grid_line".into(),
            v(vec![
                2.into(),
                0.into(),
                0.into(),
                v(vec![
                    v(vec!["a".into(), 5.into()]),
                    v(vec!["b".into()]),
                    v(vec![" ".into(), 0.into(), 3.into()]),
                ]),
                false.into(),
            ]),
        ])];
        let events = decode_redraw(&params);
        let RedrawEvent::GridLine { grid, cells, .. } = &events[0] else {
            panic!("expected grid_line, got {events:?}");
        };
        assert_eq!(*grid, 2);
        assert_eq!(
            cells,
            &[
                GridLineCell {
                    text: "a".into(),
                    hl_id: 5,
                    repeat: 1
                },
                GridLineCell {
                    text: "b".into(),
                    hl_id: 5,
                    repeat: 1
                },
                GridLineCell {
                    text: " ".into(),
                    hl_id: 0,
                    repeat: 3
                },
            ]
        );
    }

    #[test]
    fn batches_with_multiple_invocations_expand() {
        let params = vec![v(vec![
            "grid_clear".into(),
            v(vec![1.into()]),
            v(vec![2.into()]),
        ])];
        assert_eq!(
            decode_redraw(&params),
            vec![
                RedrawEvent::GridClear { grid: 1 },
                RedrawEvent::GridClear { grid: 2 }
            ]
        );
    }

    #[test]
    fn window_handles_decode_from_ext() {
        let mut payload = Vec::new();
        rmpv::encode::write_value(&mut payload, &Value::from(1000)).unwrap();
        let win = Value::Ext(1, payload);
        let params = vec![v(vec![
            "win_pos".into(),
            v(vec![
                2.into(),
                win,
                0.into(),
                0.into(),
                80.into(),
                23.into(),
            ]),
        ])];
        assert_eq!(
            decode_redraw(&params),
            vec![RedrawEvent::WinPos {
                grid: 2,
                win: Handle(1000),
                start_row: 0,
                start_col: 0,
                width: 80,
                height: 23
            }]
        );
    }

    #[test]
    fn malformed_events_are_skipped_and_unknown_passed_through() {
        let params = vec![
            v(vec!["grid_resize".into(), v(vec!["oops".into()])]),
            v(vec!["some_future_event".into(), v(vec![1.into()])]),
            v(vec!["flush".into(), v(vec![])]),
        ];
        let events = decode_redraw(&params);
        assert_eq!(events.len(), 2);
        assert!(
            matches!(&events[0], RedrawEvent::Unknown { name, .. } if name == "some_future_event")
        );
        assert_eq!(events[1], RedrawEvent::Flush);
    }

    #[test]
    fn default_colors_treat_negative_as_unset() {
        let params = vec![v(vec![
            "default_colors_set".into(),
            v(vec![
                0xffffff.into(),
                (-1).into(),
                0xff0000.into(),
                0.into(),
                0.into(),
            ]),
        ])];
        assert_eq!(
            decode_redraw(&params),
            vec![RedrawEvent::DefaultColorsSet {
                fg: Some(0xffffff),
                bg: None,
                sp: Some(0xff0000)
            }]
        );
    }
}
