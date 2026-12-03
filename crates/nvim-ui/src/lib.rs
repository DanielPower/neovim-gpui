//! Embedding Neovim as a UI client.
//!
//! [`Neovim::spawn`] starts `nvim --embed`, and [`Neovim::ui_attach`] registers us
//! as a UI. Neovim then streams `redraw` notifications, which the RPC reader
//! thread turns into typed [`redraw::RedrawEvent`]s with [`redraw::decode_redraw`].

pub mod env;
pub mod gesture;
pub mod redraw;
pub mod rpc;
pub mod scroll;
pub mod ui;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rmpv::Value;

use crate::redraw::Handle;

pub use rpc::{Client, Notification, RpcError};

/// The oldest Neovim we support. 0.12 is the first to say exactly where each
/// float is and how floats stack (`win_float_pos`'s `compindex` and screen
/// position), and to drop the "Press ENTER" prompt with `ext_messages`.
pub const MIN_VERSION: Version = Version {
    major: 0,
    minor: 12,
    patch: 0,
};

/// The first Neovim that sends a newly attached UI its window grids in full
/// (neovim/neovim#42667, in 0.13 nightlies from 2026-11-16).
const GRIDS_RESENT_ON_ATTACH: Version = Version {
    major: 0,
    minor: 13,
    patch: 0,
};

/// Where the windows of a tab page are: `(window, row, col)` on the global
/// grid.
pub type WindowLayout = Vec<(Handle, u64, u64)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// How to launch the embedded Neovim.
#[derive(Debug, Clone)]
pub struct SpawnConfig {
    /// Path to the `nvim` binary. Defaults to `$NVIM_GPUI_NVIM`, or `nvim` on `PATH`.
    pub program: PathBuf,
    /// Extra arguments passed after `--embed`, such as files to open.
    pub args: Vec<OsString>,
    /// Environment variables to set for Neovim, on top of ours.
    pub env: Vec<(OsString, OsString)>,
    /// The folder Neovim starts in (ours if `None`).
    pub cwd: Option<PathBuf>,
    /// Where Neovim's environment came from, once [`SpawnConfig::resolve`]
    /// has chosen it. For `:checkhealth neovim_gpui`.
    pub environment: Option<env::EnvReport>,
}

impl Default for SpawnConfig {
    fn default() -> Self {
        let program = std::env::var_os("NVIM_GPUI_NVIM")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("nvim"));
        SpawnConfig {
            program,
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
            environment: None,
        }
    }
}

impl SpawnConfig {
    /// Get ready to spawn: when we weren't started from a terminal, fill in
    /// what our environment lacks from the login shell's (see [`env`]), then
    /// find `nvim` on its `PATH` or in the usual install folders. Blocks for
    /// as long as the shell takes, up to a few seconds, so call it off the UI
    /// thread.
    pub fn resolve(mut self) -> Result<Self, SpawnError> {
        // What Neovim would get without the login shell: ours, then `env`.
        let inherited: Vec<_> = std::env::vars_os()
            .chain(self.env.iter().cloned())
            .collect();
        let mut shell = None;
        let mut elapsed = None;
        let (vars, source) = env::choose(
            env::opted_out(),
            // There's no login shell to ask on Windows.
            !cfg!(windows) && env::launched_outside_terminal(),
            &inherited,
            || {
                let login = env::login_shell();
                shell = Some(Path::new(&login).display().to_string());
                let started = std::time::Instant::now();
                let vars = env::login_shell_env(&login);
                elapsed = Some(started.elapsed());
                vars
            },
        );
        match &source {
            env::EnvSource::Merged { added, path_added } => log::info!(
                "filled in {} variables and {} PATH entries from the login shell",
                added.len(),
                path_added.len()
            ),
            env::EnvSource::ShellFailed { error } => log::warn!(
                "the login shell {} {error}",
                shell.as_deref().unwrap_or_default()
            ),
            _ => {}
        }
        self.env.extend(vars);
        self.environment = Some(env::EnvReport {
            source,
            shell,
            elapsed,
        });
        let path = self
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var_os("PATH"));
        match env::find_program(&self.program, path.as_deref()) {
            Ok(program) => {
                self.program = program;
                Ok(self)
            }
            Err(searched) => Err(SpawnError::NotFound {
                program: self.program.display().to_string(),
                searched,
            }),
        }
    }
}

const QUIT_WITHOUT_UI_LUA: &str = r#"
vim.api.nvim_create_autocmd("UILeave", {
  callback = function()
    vim.schedule(function()
      if #vim.api.nvim_list_uis() == 0 then vim.cmd("qall!") end
    end)
  end,
})
"#;

/// Run by [`Neovim::ui_attach_shared`] right after attaching. Setting a
/// float's config to itself has Neovim place it again; the windows in the
/// layout have no such trick, so their positions come back instead.
const WINDOW_LAYOUT_LUA: &str = r#"
local layout, floats = {}, false
for _, win in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
  local config = vim.api.nvim_win_get_config(win)
  if config.relative ~= "" or config.external then
    floats = true
    pcall(vim.api.nvim_win_set_config, win, {})
  else
    local pos = vim.api.nvim_win_get_position(win)
    layout[#layout + 1] = { win, pos[1], pos[2] }
  end
end
-- A float keeps its grid even without ext_multigrid (see
-- renew_window_grids); a full redraw has Neovim send it all again, and
-- sends the new positions now.
if floats then vim.cmd("redraw!") end
return layout
"#;

/// Defines the functions behind [`Neovim::scroll_window`] and
/// [`Neovim::scroll_window_sideways`] once, so each scroll (a trackpad sends
/// many) runs a one-line call instead of sending and compiling all of this.
const SCROLL_LUA: &str = r#"
_G._neovim_gpui_scroll = {}

function _neovim_gpui_scroll.window(...)
local win, n, chan, method = ...
if not vim.api.nvim_win_is_valid(win) then
  vim.rpcnotify(chan, method, win, false, n, 0, 0, 0, -1, false)
  return 0
end
local key = vim.keycode(n > 0 and "<C-e>" or "<C-y>")
local done, notified = 0, false
vim.api.nvim_win_call(win, function()
  local start = vim.fn.winsaveview()
  -- Scrolled sideways, the cursor dragged along onto a line too short to
  -- reach the left edge would make Neovim scroll sideways to show it (and
  -- redraw the whole window). So let it sit past the end of lines while
  -- scrolling, then put it on the nearest line that does reach.
  local keep = not vim.wo.wrap and start.leftcol > 0
  local ve = vim.api.nvim_get_option_value("virtualedit", { scope = "local" })
  if keep then vim.cmd("noautocmd setlocal virtualedit=all") end
  for _ = 1, math.abs(n) do
    local before = vim.fn.winsaveview()
    vim.cmd("normal! " .. key)
    local after = vim.fn.winsaveview()
    if after.topline == before.topline and after.topfill == before.topfill
      and (after.skipcol or 0) == (before.skipcol or 0) then
      break
    end
    done = done + 1
  end
  if not keep then return end
  -- Show the rows scrolled first, in a redraw of their own: moving the
  -- cursor below may move the window sideways, which redraws every line
  -- instead of scrolling them.
  done = n > 0 and done or -done
  vim.rpcnotify(chan, method, win, false, n, done, 0, 0, -1, false)
  notified = true
  vim.cmd("redraw")
  local view = vim.fn.winsaveview()
  local so = math.min(vim.api.nvim_get_option_value("scrolloff", {}),
    math.floor((vim.api.nvim_win_get_height(0) - 1) / 2))
  local bottom, last = vim.fn.line("w$"), vim.fn.line("$")
  local lo = view.topline == 1 and 1 or view.topline + so
  local hi = bottom == last and last or bottom - so
  local best, best_width
  for d = 0, math.max(hi - lo, 0) do
    for _, l in ipairs({ view.lnum + d, view.lnum - d }) do
      if l >= lo and l <= hi and vim.fn.foldclosed(l) == -1 then
        local width = vim.fn.strdisplaywidth(vim.fn.getline(l))
        if width > start.leftcol then
          best, best_width = l, width
          goto found
        end
      end
    end
  end
  ::found::
  local vcol = vim.fn.virtcol(".") - 1
  vim.cmd("noautocmd setlocal virtualedit=" .. ve)
  if best then
    vcol = math.min(math.max(vcol, start.leftcol), best_width - 1)
  else
    -- None does: the end of the nearest line in view.
    best = math.min(math.max(view.lnum, lo), math.max(hi, lo))
    vcol = vim.fn.strdisplaywidth(vim.fn.getline(best)) - 1
  end
  vim.api.nvim_win_set_cursor(0, { best, math.max(vim.fn.virtcol2col(0, best, vcol + 1) - 1, 0) })
  -- Have Neovim bring the cursor into view now (wincol does), so any move
  -- sideways is known before the redraw.
  vim.fn.wincol()
  local now = vim.fn.winsaveview()
  if now.leftcol ~= start.leftcol then
    -- No line in view reaches that far: it had to move sideways after all.
    -- Say so before the redraw, which the GUI slides across.
    vim.cmd("normal! 99999zl")
    local max = vim.fn.winsaveview().leftcol
    vim.fn.winrestview(now)
    vim.rpcnotify(chan, method, win, true, 0, now.leftcol - start.leftcol,
      vim.fn.getwininfo(win)[1].textoff, now.leftcol, max, true)
  end
end)
if not notified then
  done = n > 0 and done or -done
  -- Before the redraw that shows it, so the GUI knows those rows are ours.
  vim.rpcnotify(chan, method, win, false, n, done, 0, 0, -1, false)
end
return done
end

function _neovim_gpui_scroll.sideways(...)
local win, n, chan, method = ...
if not vim.api.nvim_win_is_valid(win) then
  vim.rpcnotify(chan, method, win, true, n, 0, 0, 0, -1, false)
  return { 0, 0, 0, 0 }
end
local done, leftcol, max = 0, 0, 0
-- Anything else pending is drawn first, in a redraw of its own, so the next
-- one is only this scroll.
vim.cmd("redraw")
vim.api.nvim_win_call(win, function()
  if vim.wo.wrap then return end
  local before = vim.fn.winsaveview().leftcol
  if n ~= 0 then
    vim.cmd("normal! " .. math.abs(n) .. (n > 0 and "zl" or "zh"))
  end
  local view = vim.fn.winsaveview()
  leftcol = view.leftcol
  done = leftcol - before
  -- How far it could go: `zl` stops at the end of the cursor line.
  vim.cmd("normal! 99999zl")
  max = vim.fn.winsaveview().leftcol
  vim.fn.winrestview(view)
end)
local textoff = vim.fn.getwininfo(win)[1].textoff
-- Say exactly how far it moved, then redraw it right away, so the GUI knows
-- which redraw is the scroll (and the grid as it was before).
vim.rpcnotify(chan, method, win, true, n, done, textoff, leftcol, max, false)
if done ~= 0 then vim.cmd("redraw") end
return { done, textoff, leftcol, max }
end
"#;

/// Notification sent by [`Neovim::scroll_window`] and
/// [`Neovim::scroll_window_sideways`] with how far the window scrolled (see
/// [`Scrolled`]), always just before the redraw that shows it. Coming in
/// order with the redraws (unlike the requests' answers), it tells which
/// redraws are the scrolls asked for.
pub const SCROLLED_NOTIFICATION: &str = "neovim_gpui.scrolled";

/// Notification with the current window's `leftcol` and the most it can be
/// (`-1`: no limit), whenever they may have changed.
pub const VIEW_NOTIFICATION: &str = "neovim_gpui.view";

/// Notification carrying the user's `g:neovim_gpui` settings once startup is done.
pub const CONFIG_NOTIFICATION: &str = "neovim_gpui.config";

/// Notification asking the GUI to change the font size: a step of `1`, `-1`,
/// or `0` to reset. Sent by the default zoom mappings.
pub const ZOOM_NOTIFICATION: &str = "neovim_gpui.zoom";

/// Notification describing the current buffer and which tabs have unsaved
/// changes, for the window title and tabline. See [`BufferState`].
pub const STATE_NOTIFICATION: &str = "neovim_gpui.state";

/// Notification carrying a batch of operations for the window around the
/// editor: docks, widgets, status items. Its one parameter is an array of
/// maps, each with an `op` field.
pub const UI_NOTIFICATION: &str = "neovim_gpui.ui";

/// Where the GUI drew the completion menu, in whole cells of the global
/// grid (rounded outward). See [`Neovim::pum_set_bounds`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PumBounds {
    pub width: u32,
    pub height: u32,
    pub row: u32,
    pub col: u32,
}

/// Lua modules the config hook makes available to `require`, by module name.
pub const RUNTIME: &[(&str, &str)] = &[
    (
        "neovim_gpui",
        include_str!("../runtime/lua/neovim_gpui/init.lua"),
    ),
    (
        "neovim_gpui.pum",
        include_str!("../runtime/lua/neovim_gpui/pum.lua"),
    ),
    (
        "neovim_gpui.progress",
        include_str!("../runtime/lua/neovim_gpui/progress.lua"),
    ),
    (
        "neovim_gpui.process",
        include_str!("../runtime/lua/neovim_gpui/process.lua"),
    ),
    (
        "neovim_gpui.tabs",
        include_str!("../runtime/lua/neovim_gpui/tabs.lua"),
    ),
    (
        "neovim_gpui.testing",
        include_str!("../runtime/lua/neovim_gpui/testing.lua"),
    ),
    (
        "neovim_gpui.health",
        include_str!("../runtime/lua/neovim_gpui/health.lua"),
    ),
];

mod bundled {
    include!(concat!(env!("OUT_DIR"), "/plugins.rs"));
}
pub use bundled::{PLUGINS, PLUGINS_HASH};

/// The folder holding the bundled plugins (`lua/gpui/<name>/...`), which
/// `require("gpui.<name>")` loads from.
///
/// A debug build run from its checkout uses the repository itself, so edits
/// to a plugin show on the next start. Otherwise the plugins are unpacked to
/// `$XDG_DATA_HOME/neovim-gpui/plugins-<hash>` (else
/// `~/.local/share/neovim-gpui/...`) the first time this build runs, and
/// other builds' folders are removed.
pub fn plugins_dir() -> Option<std::path::PathBuf> {
    use std::path::{Path, PathBuf};
    if cfg!(debug_assertions) {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        if repo.join("lua/gpui").is_dir() {
            return repo.canonicalize().ok();
        }
    }
    let base = match std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => {
            let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
            PathBuf::from(home).join(".local/share")
        }
    }
    .join("neovim-gpui");
    unpack_plugins(&base)
}

/// Unpack the bundled plugins to `base/plugins-<hash>`, unless they're
/// there already, and remove other builds' folders.
fn unpack_plugins(base: &std::path::Path) -> Option<std::path::PathBuf> {
    let name = format!("plugins-{PLUGINS_HASH}");
    let dir = base.join(&name);
    if dir.join(".complete").exists() {
        return Some(dir);
    }
    // Write to a folder of our own, then move it into place, so a second
    // window starting at the same time never sees half the files.
    let tmp = base.join(format!(".{name}-{}", std::process::id()));
    let unpack = || -> std::io::Result<()> {
        let _ = std::fs::remove_dir_all(&tmp);
        for (path, source) in PLUGINS {
            let file = tmp.join(path);
            std::fs::create_dir_all(file.parent().unwrap())?;
            std::fs::write(file, source)?;
        }
        std::fs::write(tmp.join(".complete"), "")?;
        Ok(())
    };
    if let Err(err) = unpack() {
        log::error!(
            "couldn't unpack the bundled plugins to {}: {err}",
            tmp.display()
        );
        let _ = std::fs::remove_dir_all(&tmp);
        return None;
    }
    if std::fs::rename(&tmp, &dir).is_err() {
        // Another window got there first.
        let _ = std::fs::remove_dir_all(&tmp);
        if !dir.join(".complete").exists() {
            return None;
        }
    }
    // Older builds' plugins.
    if let Ok(entries) = std::fs::read_dir(base) {
        for entry in entries.flatten() {
            let old = entry.file_name().to_string_lossy().into_owned();
            if old.starts_with("plugins-") && old != name {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    Some(dir)
}

/// What the app made of `'guifont'`, for `:checkhealth neovim_gpui`, which
/// can't see the installed fonts: [`Neovim::set_font_report`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontReport {
    pub guifont: String,
    /// The families found installed, in `'guifont'`'s order.
    pub resolved: Vec<String>,
    /// The families that weren't (as in the "font not installed" warning).
    pub missing: Vec<String>,
    /// The family drawn with.
    pub using: String,
    /// Whether `'guifont'` is Neovim's own default, which no one chose.
    pub default: bool,
}

/// A [`FontReport`] for Lua (`require("neovim_gpui")._font`, read by
/// `:checkhealth neovim_gpui`).
fn font_value(report: &FontReport) -> Value {
    let strings = |v: &[String]| Value::Array(v.iter().map(|s| s.as_str().into()).collect());
    Value::Map(vec![
        ("guifont".into(), report.guifont.as_str().into()),
        ("resolved".into(), strings(&report.resolved)),
        ("missing".into(), strings(&report.missing)),
        ("using".into(), report.using.as_str().into()),
        ("default".into(), report.default.into()),
    ])
}

/// An [`env::EnvReport`] for Lua (`require("neovim_gpui")._environment`,
/// read by `:checkhealth neovim_gpui`).
fn environment_value(report: &env::EnvReport) -> Value {
    let strings = |v: &[String]| Value::Array(v.iter().map(|s| s.as_str().into()).collect());
    let mut map: Vec<(Value, Value)> = Vec::new();
    let mut put = |k: &str, v: Value| map.push((k.into(), v));
    match &report.source {
        env::EnvSource::Inherited { reason } => {
            put("source", "inherited".into());
            put("reason", reason.as_str().into());
        }
        env::EnvSource::OptedOut => put("source", "opted_out".into()),
        env::EnvSource::Merged { added, path_added } => {
            put("source", "merged".into());
            put("added", strings(added));
            put("path_added", strings(path_added));
        }
        env::EnvSource::ShellFailed { error } => {
            put("source", "shell_failed".into());
            put("reason", error.as_str().into());
        }
    }
    if let Some(shell) = &report.shell {
        put("shell", shell.as_str().into());
    }
    if let Some(elapsed) = report.elapsed {
        put("ms", (elapsed.as_millis() as u64).into());
    }
    Value::Map(map)
}

/// Notification naming a floating window that shows hover docs (or another
/// `open_floating_preview` float), with the font scale to draw it at.
pub const HOVER_NOTIFICATION: &str = "neovim_gpui.hover";

const CONFIG_HOOK_LUA: &str = r#"
local chan, method, zoom_method, platform, state_method, view_method, ui_method, runtime, hover_method, shared, plugins_dir, environment = ...
vim.g.neovim_gpui_running = 1

-- This runs again on a Neovim it has run on before: `:connect` back to a
-- server this app drew, or going back after a failed `:connect`. So every
-- autocmd here goes in this group, cleared first, and what can't be undone
-- (a wrapped function, a package loader) is added once and reads the
-- current run's values from `hook`.
local group = vim.api.nvim_create_augroup("neovim_gpui_hook", { clear = true })
local hook = package.loaded["neovim_gpui._hook"] or {}
package.loaded["neovim_gpui._hook"] = hook

-- Hover docs, signature help and diagnostic floats all open through
-- vim.lsp.util.open_floating_preview. Tell the GUI which windows those are,
-- so it draws them in a smaller font, in a frame of its own (so Neovim's
-- border is turned off). `hover = false` in g:neovim_gpui leaves them alone,
-- and `hover = { font_scale = 0.8 }` sets the size.
local function hover_scale()
  local config = vim.g.neovim_gpui
  local hover = nil
  if type(config) == "table" then hover = config.hover end
  if hover == false then return nil end
  local scale = type(hover) == "table" and tonumber(hover.font_scale) or 0.85
  return math.min(math.max(scale, 0.5), 1.5)
end
hook.hover_scale = hover_scale
hook.report_hover = function(win, scale)
  vim.rpcnotify(chan, hover_method, win, scale)
end
local function wrap_util(util)
  local open = util.open_floating_preview
  if hook.wrapped == util or type(open) ~= "function" then return end
  hook.wrapped = util
  util.open_floating_preview = function(contents, syntax, opts, ...)
    local scale = hook.hover_scale()
    if not scale then return open(contents, syntax, opts, ...) end
    opts = vim.tbl_extend("force", opts or {}, { border = "none" })
    local buf, win = open(contents, syntax, opts, ...)
    if type(win) == "number" and vim.api.nvim_win_is_valid(win)
      and vim.api.nvim_win_get_config(win).relative ~= "" then
      hook.report_hover(win, scale)
    end
    return buf, win
  end
end
-- vim.lsp.util loads on first use; wrap it then rather than load it now.
if package.loaded["vim.lsp.util"] then
  wrap_util(package.loaded["vim.lsp.util"])
else
  package.preload["vim.lsp.util"] = function(name)
    package.preload[name] = nil
    for i = 2, #package.loaders do
      local loader = package.loaders[i](name)
      if type(loader) == "function" then
        local util = loader(name)
        if type(util) == "table" then wrap_util(util) end
        return util
      end
    end
    error("module '" .. name .. "' not found")
  end
end

-- Our Lua modules (require("neovim_gpui") and friends), for the user's config
-- and plugins.
for name, source in pairs(runtime) do
  package.preload[name] = function()
    return assert(loadstring(source, "@" .. name:gsub("%.", "/") .. ".lua"))()
  end
end
-- The bundled plugins (require("gpui.tasks") and so on), found after
-- anything on 'runtimepath', so a copy of the user's own wins. A loader
-- rather than a 'runtimepath' entry, which plugin managers often reset.
hook.plugins_dir = plugins_dir
if not hook.loader then
  hook.loader = function(name)
    local dir = hook.plugins_dir
    if type(dir) ~= "string" or (name ~= "gpui" and name:sub(1, 5) ~= "gpui.") then
      return nil
    end
    local rel = dir .. "/lua/" .. name:gsub("%.", "/")
    for _, path in ipairs({ rel .. ".lua", rel .. "/init.lua" }) do
      if vim.uv.fs_stat(path) then
        return assert(loadfile(path))
      end
    end
    return "\n\tno bundled plugin '" .. rel .. ".lua'"
  end
  table.insert(package.loaders, hook.loader)
end
local gui = require("neovim_gpui")
gui._environment = environment
gui._setup(chan, ui_method)
require("neovim_gpui.pum")._setup(function(win)
  local scale = hover_scale()
  if scale then vim.rpcnotify(chan, hover_method, win, scale) end
end)
local sides = { left = true, right = true, bottom = true }
local usage = "usage: :Gpui toggle|open|close left|right|bottom, :Gpui focus {widget}|left|right|bottom, "
  .. ":Gpui layout [{module}], :Gpui window, :Gpui folder [{dir}], :Gpui recent"
vim.api.nvim_create_user_command("Gpui", function(opts)
  local sub, a = opts.fargs[1], opts.fargs[2]
  if (sub == "toggle" or sub == "open" or sub == "close") and sides[a] then
    gui.dock(sub, a)
  elseif sub == "window" then
    gui.new_window()
  elseif sub == "recent" then
    gui.open_recent()
  elseif sub == "folder" then
    gui.open_folder(a and table.concat(vim.list_slice(opts.fargs, 2), " ") or nil)
  elseif sub == "focus" and sides[a] then
    gui.focus_dock(a)
  elseif sub == "focus" and a then
    local w = gui.get_widget(a)
    if not w then
      vim.notify("Gpui: no widget " .. a, vim.log.levels.ERROR)
    else
      w:focus()
    end
  elseif sub == "layout" then
    if a then
      gui.layout(a)
    else
      -- Edit the layout module in use.
      local module = gui.layout_module()
      local file = module and (vim.api.nvim_get_runtime_file("lua/" .. module:gsub("%.", "/") .. ".lua", false)[1]
        or vim.api.nvim_get_runtime_file("lua/" .. module:gsub("%.", "/") .. "/init.lua", false)[1])
      if file then
        vim.cmd.edit(vim.fn.fnameescape(file))
      else
        vim.notify("Gpui: no layout module in use; see require(\"neovim_gpui\").layout()", vim.log.levels.WARN)
      end
    end
  else
    vim.notify(usage, vim.log.levels.ERROR)
  end
end, {
  nargs = "+",
  desc = "neovim-gpui: control the window around the editor",
  complete = function(arg, line)
    local words = vim.split(line, "%s+")
    local n, sub = #words, words[2]
    local choices
    if n <= 2 then
      choices = { "toggle", "open", "close", "focus", "layout", "window", "folder", "recent" }
    elseif sub == "folder" then
      return vim.fn.getcompletion(arg, "dir")
    elseif n == 3 and sub == "focus" then
      choices = vim.list_extend({ "left", "right", "bottom" }, gui.widget_ids())
    elseif n == 3 and sub == "layout" then
      choices = {}
    elseif n == 3 then
      choices = { "left", "right", "bottom" }
    else
      choices = {}
    end
    return vim.tbl_filter(function(w) return vim.startswith(w, arg) end, choices)
  end,
})

-- Tell the GUI how far the current window is scrolled sideways and how far
-- `zl` could take it (to the end of the cursor line), so smooth scrolling
-- stops at the edges.
local sent_view, view_pending = {}, false
local function send_view()
  view_pending = false
  local win = vim.api.nvim_get_current_win()
  local leftcol, max = 0, 0
  if not vim.wo[win].wrap then
    leftcol = vim.fn.winsaveview().leftcol
    if vim.api.nvim_get_option_value("virtualedit", {}):find("all") then
      max = -1
    else
      max = math.max(0, vim.fn.strdisplaywidth(vim.api.nvim_get_current_line()) - 1)
    end
  end
  local key = leftcol .. ":" .. max
  if sent_view[win] ~= key then
    sent_view[win] = key
    vim.rpcnotify(chan, view_method, win, leftcol, max)
  end
end
vim.api.nvim_create_autocmd({
  "WinScrolled", "CursorMoved", "CursorMovedI", "BufWinEnter", "WinEnter",
  "TextChanged", "TextChangedI", "OptionSet",
}, {
  group = group,
  callback = function()
    if not view_pending then
      view_pending = true
      vim.schedule(send_view)
    end
  end,
})

-- Tell the GUI about the current buffer and modified tabs whenever they may
-- have changed, at most once per event loop turn.
local pending = false
-- A floating window (a picker's prompt, an entered hover) never names the
-- window title: the last non-floating window in the tab does. Remembered as
-- it's left, since entering a float may happen in the same turn.
local function is_float(win)
  return vim.api.nvim_win_get_config(win).relative ~= ""
end
local last_normal
vim.api.nvim_create_autocmd("WinLeave", {
  group = group,
  callback = function()
    local win = vim.api.nvim_get_current_win()
    if not is_float(win) then last_normal = win end
  end,
})
local function title_win()
  local win = vim.api.nvim_get_current_win()
  if not is_float(win) then return win end
  local tab = vim.api.nvim_get_current_tabpage()
  if last_normal and vim.api.nvim_win_is_valid(last_normal)
    and vim.api.nvim_win_get_tabpage(last_normal) == tab then
    return last_normal
  end
  -- Never left one here (a float from the start, or a new tab): the first.
  for _, w in ipairs(vim.api.nvim_tabpage_list_wins(tab)) do
    if not is_float(w) then return w end
  end
  return win
end
local function send_state()
  pending = false
  local modified_tabs = {}
  for _, tab in ipairs(vim.api.nvim_list_tabpages()) do
    for _, win in ipairs(vim.api.nvim_tabpage_list_wins(tab)) do
      if vim.bo[vim.api.nvim_win_get_buf(win)].modified then
        table.insert(modified_tabs, tab)
        break
      end
    end
  end
  local win = title_win()
  local buf = vim.api.nvim_win_get_buf(win)
  -- What its tab calls it, for the window title of a buffer that isn't a file.
  local tabs = require("neovim_gpui.tabs")
  local ok, label = pcall(tabs.name, buf, win)
  local path_ok, path = pcall(tabs.path, buf)
  vim.rpcnotify(chan, state_method, {
    name = vim.api.nvim_buf_get_name(buf),
    label = ok and type(label) == "string" and label or "",
    path = path_ok and type(path) == "string" and path or "",
    buftype = vim.bo[buf].buftype,
    modified = vim.bo[buf].modified,
    cwd = vim.fn.getcwd(),
    modified_tabs = modified_tabs,
  })
end
vim.api.nvim_create_autocmd({
  "VimEnter", "BufEnter", "BufWinEnter", "BufModifiedSet", "BufWritePost", "BufFilePost",
  "WinEnter", "TabEnter", "TabNew", "TabClosed", "DirChanged",
}, {
  group = group,
  callback = function()
    if not pending then
      pending = true
      vim.schedule(send_state)
    end
  end,
})

-- Shortcuts people expect from a GUI app. Each applies only where the user
-- (or a plugin) hasn't mapped the key, and `default_mappings = false` in
-- g:neovim_gpui turns them all off. One of ours from an earlier run of this
-- hook is replaced, as it talks to the channel of that run.
local function default_mappings()
  local function map(modes, lhs, rhs, desc)
    for _, mode in ipairs(modes) do
      local current = vim.fn.maparg(lhs, mode, false, true)
      if vim.tbl_isempty(current) or (current.desc or ""):find("^neovim%-gpui: ") then
        -- <Plug> mappings need remapping; they also name the key in the
        -- tooltips of the buttons that do the same.
        local plug = type(rhs) == "string" and rhs:find("^<Plug>") ~= nil
        vim.keymap.set(mode, lhs, rhs, { desc = "neovim-gpui: " .. desc, silent = true, remap = plug })
      end
    end
  end
  local function paste()
    local text = vim.fn.getreg("+")
    if text ~= "" then
      vim.api.nvim_paste(text, true, -1)
    end
  end
  local function zoom(step)
    return function() vim.rpcnotify(chan, zoom_method, step) end
  end
  local all = { "n", "v", "i", "c", "t" }
  -- <C-w> and a direction carries on into the docks at the edge of
  -- Neovim's windows (see gui.wincmd), from Normal and Visual mode.
  for dir, keys in pairs({
    h = { "h", "<C-h>", "<Left>" },
    j = { "j", "<C-j>", "<Down>" },
    k = { "k", "<C-k>", "<Up>" },
    l = { "l", "<C-l>", "<Right>" },
  }) do
    for _, key in ipairs(keys) do
      map({ "n", "x" }, "<C-w>" .. key, function() gui.wincmd(dir) end, "window " .. dir .. ", or the dock that way")
    end
  end
  -- And from the terminal panel in Terminal mode (`<C-w>.` sends <C-w>).
  map({ "t" }, "<C-w>", function() gui.term_ctrl_w() end, "window command in the terminal panel")
  if platform == "macos" then
    map({ "n", "v", "i" }, "<D-s>", "<Cmd>write<CR>", "save")
    map({ "v" }, "<D-c>", '"+y', "copy")
    map({ "v" }, "<D-x>", '"+d', "cut")
    map(all, "<D-v>", paste, "paste")
    map({ "n" }, "<D-z>", "u", "undo")
    map({ "i" }, "<D-z>", "<C-o>u", "undo")
    map({ "n" }, "<D-S-z>", "<C-r>", "redo")
    map({ "i" }, "<D-S-z>", "<C-o><C-r>", "redo")
    map({ "n", "v", "i" }, "<D-a>", "<C-\\><C-n>ggVG", "select all")
    map(all, "<D-w>", "<Cmd>confirm quit<CR>", "close window")
    -- A server we only connected to keeps running: leave it instead.
    map(all, "<D-q>", shared and "<Cmd>detach<CR>" or "<Cmd>confirm qall<CR>", "quit")
    map(all, "<D-=>", zoom(1), "zoom in")
    map(all, "<D-+>", zoom(1), "zoom in")
    map(all, "<D-->", zoom(-1), "zoom out")
    map(all, "<D-0>", zoom(0), "reset zoom")
    map(all, "<D-n>", function() gui.new_window() end, "new window")
    map(all, "<D-o>", function() gui.open_folder() end, "open folder")
    map(all, "<D-b>", "<Plug>(gpui-toggle-left)", "toggle left panel")
    map(all, "<D-M-b>", "<Plug>(gpui-toggle-right)", "toggle right panel")
    map(all, "<D-j>", "<Plug>(gpui-toggle-bottom)", "toggle bottom panel")
  else
    map({ "v" }, "<C-S-c>", '"+y', "copy")
    map(all, "<C-S-v>", paste, "paste")
    map(all, "<C-=>", zoom(1), "zoom in")
    map(all, "<C-+>", zoom(1), "zoom in")
    map(all, "<C-->", zoom(-1), "zoom out")
    map(all, "<C-0>", zoom(0), "reset zoom")
    map(all, "<C-S-n>", function() gui.new_window() end, "new window")
    map(all, "<C-S-o>", function() gui.open_folder() end, "open folder")
    -- Ctrl+B and Ctrl+J are Neovim's own keys, so these take Shift too.
    map(all, "<C-S-b>", "<Plug>(gpui-toggle-left)", "toggle left panel")
    map(all, "<C-M-S-b>", "<Plug>(gpui-toggle-right)", "toggle right panel")
    map(all, "<C-S-j>", "<Plug>(gpui-toggle-bottom)", "toggle bottom panel")
  end
end

-- The bundled plugins' folder also holds :help neovim-gpui and the stub
-- that lets :checkhealth find neovim_gpui's check. It goes on 'runtimepath'
-- after startup, at the end, as plugin managers reset it while the config
-- runs.
local function add_runtime()
  if type(plugins_dir) ~= "string" then return end
  if not vim.tbl_contains(vim.opt.runtimepath:get(), plugins_dir) then
    vim.opt.runtimepath:append(plugins_dir)
  end
  local doc = plugins_dir .. "/doc"
  if vim.uv.fs_stat(doc) and not vim.uv.fs_stat(doc .. "/tags") then
    pcall(vim.cmd.helptags, vim.fn.fnameescape(doc))
  end
end

-- The GUI turns off the ext_* options g:neovim_gpui does once the config
-- reaches it, which is after VimEnter. Plugins check nvim_list_uis() as soon
-- as VimEnter is over (noice.nvim on VeryLazy), so wait here, briefly, until
-- they're off.
local function wait_for_extensions(want)
  if #want == 0 then return end
  local done = vim.wait(2000, function()
    for _, ui in ipairs(vim.api.nvim_list_uis()) do
      if ui.chan == chan then
        for _, name in ipairs(want) do
          if ui[name] then return false end
        end
      end
    end
    return true
  end, 5)
  if not done then
    vim.notify("neovim-gpui: waited 2 s at startup for the app to turn off "
      .. table.concat(want, ", ") .. "; it hasn't yet. See :help neovim-gpui-noice",
      vim.log.levels.WARN)
  end
end

local function on_enter()
  add_runtime()
  local config = vim.g.neovim_gpui
  if type(config) ~= "table" then config = {} end
  if config.default_mappings ~= false then
    default_mappings()
  end
  gui._shortcuts_changed()
  local plan = gui._ext_plan(config)
  if plan.warning then
    vim.notify("neovim-gpui: " .. plan.warning
      .. " For noice.nvim, set native_ui = false. See :help neovim-gpui-noice",
      vim.log.levels.WARN)
  end
  vim.rpcnotify(chan, method, vim.tbl_isempty(config) and vim.empty_dict() or config, plan.off)
  wait_for_extensions(plan.off)
end
if vim.v.vim_did_enter == 1 then
  -- A server that was already running (`:connect`): its startup is over.
  vim.schedule(on_enter)
  vim.schedule(send_state)
else
  vim.api.nvim_create_autocmd("VimEnter", { group = group, once = true, callback = on_enter })
end
"#;

/// The `ext_*` options to turn off, from a [`CONFIG_NOTIFICATION`]'s
/// parameters: e.g. `ext_cmdline`, `ext_popupmenu` and `ext_messages` for
/// noice.nvim (`native_ui = false`). The Lua decides which, by the rule in
/// `_ext_plan` (`runtime/lua/neovim_gpui/init.lua`) that the startup wait and
/// `:checkhealth` go by too; this only reads its answer. Options can only be
/// turned off: everything this frontend supports is on by default.
pub fn config_disabled_extensions(params: &[Value]) -> Vec<String> {
    const KNOWN: [&str; 4] = [
        "ext_cmdline",
        "ext_popupmenu",
        "ext_messages",
        "ext_tabline",
    ];
    let Some(Value::Array(names)) = params.get(1) else {
        return Vec::new();
    };
    names
        .iter()
        .filter_map(Value::as_str)
        .filter(|name| KNOWN.contains(name))
        .map(String::from)
        .collect()
}

fn int_param(params: &[Value], i: usize) -> Option<i64> {
    params.get(i).and_then(redraw::decode_handle).map(|h| h.0)
}

/// A `leftcol` limit as the Lua sends it: negative (or absurdly large, with
/// 'virtualedit' set to all) means none.
fn max_leftcol(max: i64) -> Option<i64> {
    (0..99_999).contains(&max).then_some(max)
}

/// A decoded [`SCROLLED_NOTIFICATION`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scrolled {
    pub win: Handle,
    /// Columns rather than rows.
    pub sideways: bool,
    /// What was asked for (0 for a jump).
    pub requested: i64,
    /// How far it went (positive: down or right).
    pub done: i64,
    pub textoff: usize,
    /// For sideways: `leftcol` after, and the most it can be.
    pub leftcol: i64,
    pub max_leftcol: Option<i64>,
    /// Neovim moved sideways on its own, during a vertical scroll, rather
    /// than for a sideways scroll we asked for.
    pub jump: bool,
}

/// Decode a [`SCROLLED_NOTIFICATION`]'s params.
pub fn decode_scrolled(params: &[Value]) -> Option<Scrolled> {
    let int = |i| int_param(params, i);
    let flag = |i: usize| params.get(i).and_then(Value::as_bool);
    Some(Scrolled {
        win: Handle(int(0)?),
        sideways: flag(1)?,
        requested: int(2)?,
        done: int(3)?,
        textoff: int(4)?.max(0) as usize,
        leftcol: int(5)?,
        max_leftcol: max_leftcol(int(6)?),
        jump: flag(7).unwrap_or(false),
    })
}

/// The window and font scale from a [`HOVER_NOTIFICATION`].
pub fn decode_hover(params: &[Value]) -> Option<(Handle, f32)> {
    let win = Handle(int_param(params, 0)?);
    let scale = params
        .get(1)
        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|i| i as f64)))? as f32;
    (scale.is_finite() && scale > 0.0).then_some((win, scale))
}

/// Decode a [`VIEW_NOTIFICATION`]'s params: window, `leftcol`, its limit.
pub fn decode_view(params: &[Value]) -> Option<(Handle, i64, Option<i64>)> {
    let int = |i| int_param(params, i);
    Some((Handle(int(0)?), int(1)?, max_leftcol(int(2)?)))
}

/// What the GUI shows about the current buffer outside the grid: the window
/// title, the "edited" marker, and modified markers in the tabline. While a
/// floating window has focus, the buffer is the last non-floating window's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BufferState {
    /// Full path of the current buffer, or empty for an unnamed one.
    pub name: String,
    pub buftype: String,
    /// What its buffer tab calls it (`sh`, `Git`, `menu.rs (index)`), from
    /// the same rules as the tabs; empty if unknown.
    pub label: String,
    /// For a buffer that isn't a file, the file or folder on disk it stands
    /// for (oil's folder, the work-tree file behind a revision, a
    /// terminal's folder); empty if none. It may not exist.
    pub path: String,
    pub modified: bool,
    pub cwd: String,
    /// Tab handles with a modified buffer in one of their windows.
    pub modified_tabs: Vec<i64>,
}

impl BufferState {
    /// Decode a [`STATE_NOTIFICATION`] payload.
    pub fn from_value(value: &Value) -> Option<Self> {
        let map = value.as_map()?;
        let get = |key: &str| {
            map.iter()
                .find(|(k, _)| k.as_str() == Some(key))
                .map(|(_, v)| v)
        };
        let string = |key: &str| get(key).and_then(Value::as_str).unwrap_or("").to_string();
        let modified_tabs = match get("modified_tabs") {
            Some(Value::Array(tabs)) => tabs.iter().filter_map(Value::as_i64).collect(),
            _ => Vec::new(),
        };
        Some(BufferState {
            name: string("name"),
            buftype: string("buftype"),
            label: string("label"),
            path: string("path"),
            modified: get("modified").and_then(Value::as_bool).unwrap_or(false),
            cwd: string("cwd"),
            modified_tabs,
        })
    }

    /// A window title: the file name, then its folder (with `~` for home).
    /// A buffer that isn't a file (a terminal, a URL such as
    /// `fugitive://...` or `oil://...`, or an unnamed special buffer such as
    /// the quickfix list) gets its tab's name, then the folder its `path`
    /// is in (a terminal's: that folder) if that's on disk, else the working
    /// folder. Checking the disk is why callers should cache this.
    pub fn title(&self) -> String {
        let home = std::env::var("HOME").unwrap_or_default();
        let tilde = |dir: String| match dir.strip_prefix(&home) {
            Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
                format!("~{rest}")
            }
            _ => dir,
        };
        let join = |file: String, dir: String| {
            if dir.is_empty() {
                file
            } else {
                format!("{file} \u{2014} {dir}")
            }
        };
        let special = self.name.is_empty()
            && !self.buftype.is_empty()
            && !matches!(self.label.as_str(), "" | "[No Name]");
        if self.buftype == "terminal" || is_url(&self.name) || special {
            let label = match self.label.as_str() {
                "" if self.buftype == "terminal" => "Terminal",
                "" => &self.name,
                label => label,
            };
            let on_disk = std::path::Path::new(&self.path);
            let dir = if self.path.is_empty() || !on_disk.exists() {
                self.cwd.clone()
            } else if self.buftype == "terminal" {
                self.path.clone()
            } else {
                on_disk
                    .parent()
                    .map(|d| d.to_string_lossy().into_owned())
                    .unwrap_or_default()
            };
            return join(label.to_string(), tilde(dir));
        }
        if self.name.is_empty() {
            return "[No Name]".into();
        }
        let path = std::path::Path::new(&self.name);
        let file = path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.name.clone());
        let dir = path
            .parent()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default();
        join(file, tilde(dir))
    }
}

/// Whether a buffer name is a URL (`scheme://...`) rather than a path.
fn is_url(name: &str) -> bool {
    name.split_once("://").is_some_and(|(scheme, _)| {
        let mut chars = scheme.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    })
}

/// UI extensions to request in `nvim_ui_attach`. See `:help ui-option`.
///
/// The defaults are what a native GUI wants: per-window grids (`ext_multigrid`,
/// which implies `ext_linegrid`), semantic highlight info (`ext_hlstate`),
/// 24-bit color, and the command line, completion menu, messages and tabline
/// handed to us to draw natively instead of being drawn into a grid. The `ext_*`
/// options can be switched later with [`Neovim::set_ui_option`].
#[derive(Debug, Clone)]
pub struct UiOptions {
    pub rgb: bool,
    pub ext_linegrid: bool,
    pub ext_multigrid: bool,
    pub ext_hlstate: bool,
    pub ext_cmdline: bool,
    pub ext_popupmenu: bool,
    pub ext_messages: bool,
    pub ext_tabline: bool,
}

impl Default for UiOptions {
    fn default() -> Self {
        UiOptions {
            rgb: true,
            ext_linegrid: true,
            ext_multigrid: true,
            ext_hlstate: true,
            ext_cmdline: true,
            ext_popupmenu: true,
            ext_messages: true,
            ext_tabline: true,
        }
    }
}

impl UiOptions {
    fn to_value(&self) -> Value {
        let opts = [
            ("rgb", self.rgb),
            ("ext_linegrid", self.ext_linegrid),
            ("ext_multigrid", self.ext_multigrid),
            ("ext_hlstate", self.ext_hlstate),
            ("ext_cmdline", self.ext_cmdline),
            ("ext_popupmenu", self.ext_popupmenu),
            ("ext_messages", self.ext_messages),
            ("ext_tabline", self.ext_tabline),
        ];
        Value::Map(
            opts.into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }
}

/// What `nvim_get_api_info` tells us about the instance.
#[derive(Debug, Clone)]
pub struct ApiInfo {
    pub channel_id: u64,
    pub version: Version,
}

#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    #[error("could not find {program}")]
    NotFound {
        program: String,
        /// The folders that were searched; empty when `program` was a path.
        searched: Vec<PathBuf>,
    },
    #[error("could not start {program}: {source}")]
    Spawn {
        program: String,
        source: std::io::Error,
    },
}

/// A running Neovim we're attached to: one we started with `--embed`, or a
/// server we connected to over its socket.
pub struct Neovim {
    client: Client,
    /// The process, when we started it.
    child: Mutex<Option<Child>>,
    /// Stop the server when we let go of it (see [`Neovim::own_server`]).
    owns_server: AtomicBool,
    /// Our channel id, once known (0 until then): Lua we run notifies us on it.
    channel: AtomicU64,
    /// Whether [`SCROLL_LUA`] has been run in this Neovim.
    scroll_defined: AtomicBool,
    /// Where its environment came from, when we know.
    environment: Mutex<Option<env::EnvReport>>,
    /// The address we connected to, for a server we didn't start.
    server: Option<String>,
    /// A connection back to a Neovim we drew before (see
    /// [`Neovim::take_over`]).
    returned: AtomicBool,
}

impl Neovim {
    /// Start `nvim --embed`. Neovim waits for `nvim_ui_attach` before it finishes
    /// startup, so call [`Neovim::ui_attach`] next.
    pub fn spawn(
        config: &SpawnConfig,
    ) -> Result<(Self, async_channel::Receiver<Notification>), SpawnError> {
        let mut command = Command::new(&config.program);
        if let Some(cwd) = &config.cwd {
            command.current_dir(cwd);
        }
        // Without this, a GUI app that starts the console program `nvim` gets a
        // console window for it.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .arg("--embed")
            .args(&config.args)
            .envs(config.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|source| SpawnError::Spawn {
                program: config.program.display().to_string(),
                source,
            })?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let (client, notifications) = Client::new(stdout, stdin);
        Ok((
            Neovim {
                client,
                child: Mutex::new(Some(child)),
                owns_server: AtomicBool::new(false),
                channel: AtomicU64::new(0),
                scroll_defined: AtomicBool::new(false),
                environment: Mutex::new(config.environment.clone()),
                server: None,
                returned: AtomicBool::new(false),
            },
            notifications,
        ))
    }

    /// Connect to a Neovim server listening at `addr` (a socket path, as in
    /// `v:servername`), such as the one `:restart` starts. Attach with
    /// [`Neovim::ui_attach`] as for an embedded one.
    #[cfg(unix)]
    pub fn connect(addr: &str) -> std::io::Result<(Self, async_channel::Receiver<Notification>)> {
        let stream = std::os::unix::net::UnixStream::connect(addr)?;
        let reader = stream.try_clone()?;
        let (client, notifications) = Client::new(reader, stream);
        Ok((
            Neovim {
                client,
                child: Mutex::new(None),
                owns_server: AtomicBool::new(false),
                channel: AtomicU64::new(0),
                scroll_defined: AtomicBool::new(false),
                environment: Mutex::new(None),
                server: Some(addr.to_string()),
                returned: AtomicBool::new(false),
            },
            notifications,
        ))
    }

    /// Where this Neovim's own server listens (`v:servername`): the way
    /// back to it once `:connect` has closed our channel.
    pub async fn server_address(&self) -> Result<String, RpcError> {
        let addr = self
            .client
            .request("nvim_get_vvar", vec!["servername".into()])
            .await?;
        Ok(addr.as_str().unwrap_or_default().to_owned())
    }

    /// This is a new connection to the Neovim `old` was connected to (after
    /// `:connect` closed `old`'s channel): take over what `old` held of it,
    /// so letting go of `old` doesn't stop it, and letting go of this does
    /// what letting go of `old` would have.
    pub fn take_over(&self, old: &Neovim) {
        if let (Ok(mut mine), Ok(mut theirs)) = (self.child.lock(), old.child.lock()) {
            *mine = theirs.take();
        }
        self.owns_server.store(
            old.owns_server.swap(false, Ordering::Relaxed),
            Ordering::Relaxed,
        );
        self.set_environment(old.environment());
        self.returned.store(true, Ordering::Relaxed);
    }

    /// Whether a UI may have drawn this Neovim and detached from it, so
    /// attach with [`Neovim::ui_attach_shared`]: a server we connected to
    /// (`:connect`), or the one we went back to after `:connect` failed.
    pub fn drawn_before(&self) -> bool {
        self.is_shared() || self.returned.load(Ordering::Relaxed)
    }

    /// Stop the server when we let go of it, as an embedded Neovim stops when
    /// its pipe closes: for a server that exists only for us, like the one
    /// `:restart` starts in place of the one we embedded. It also quits by
    /// itself once no UI is attached, in case we go away without saying so.
    pub fn own_server(&self) -> Result<(), RpcError> {
        self.owns_server.store(true, Ordering::Relaxed);
        self.notify_lua(QUIT_WITHOUT_UI_LUA, vec![])
    }

    /// A server someone else started, which we only connected to (`:connect`):
    /// closing the window detaches from it instead of quitting it.
    pub fn is_shared(&self) -> bool {
        !self.owns_server.load(Ordering::Relaxed)
            && self.child.lock().map(|c| c.is_none()).unwrap_or(false)
    }

    /// Where this Neovim's environment came from, if we started it.
    pub fn environment(&self) -> Option<env::EnvReport> {
        self.environment.lock().ok().and_then(|e| e.clone())
    }

    /// Say where this Neovim's environment came from: for the server
    /// `:restart` starts, which inherits its predecessor's. Call before
    /// [`Neovim::install_config_hook`].
    pub fn set_environment(&self, report: Option<env::EnvReport>) {
        if let Ok(mut e) = self.environment.lock() {
            *e = report;
        }
    }

    /// Tell `:checkhealth neovim_gpui` what the app made of `'guifont'`.
    /// Send it each time the font is resolved, so it stays current.
    pub fn set_font_report(&self, report: &FontReport) -> Result<(), RpcError> {
        self.notify_lua(
            "require('neovim_gpui')._font = ...",
            vec![font_value(report)],
        )
    }

    /// Stop being its UI, leaving the server running.
    pub fn ui_detach(&self) -> Result<(), RpcError> {
        self.client.notify("nvim_ui_detach", vec![])
    }

    /// Attach as the UI of a server we connected to (`:connect`), which an
    /// earlier UI may have drawn and detached from. Returns where the
    /// windows of the current tab page are, as `(window, row, col)` on the
    /// global grid, for [`crate::ui::UiState::pending_layout`]. Not for a
    /// Neovim we started: use [`Neovim::ui_attach`].
    ///
    /// Neovim assumes such a UI already has two things it doesn't (#98):
    ///
    /// - The windows' contents. Window grids outlive the UI that drew them,
    ///   and Neovim sends only the cells that differ, so the text the last
    ///   UI saw never reaches us. Fixed in Neovim by neovim/neovim#42667;
    ///   for older ones, see [`Neovim::renew_window_grids`].
    /// - Where the windows are. `win_pos` is sent only for windows that
    ///   moved since it last was (upstream too), so the layout is read here
    ///   and the floats are placed again (see [`WINDOW_LAYOUT_LUA`]).
    pub async fn ui_attach_shared(
        &self,
        width: u64,
        height: u64,
        opts: &UiOptions,
        version: Version,
    ) -> Result<WindowLayout, RpcError> {
        if version < GRIDS_RESENT_ON_ATTACH
            && let Err(err) = self.renew_window_grids((width, height)).await
        {
            log::warn!("could not have Neovim redraw its windows: {err}");
        }
        // Sent one after the other, so the layout costs no round trip of its
        // own, and read after attaching's redraw.
        let (attached, layout) = futures::join!(
            self.ui_attach(width, height, opts),
            self.exec_lua(WINDOW_LAYOUT_LUA, vec![])
        );
        attached?;
        // We're attached: without the layout we're only as blank as before.
        let wins = match layout {
            Ok(Value::Array(wins)) => wins,
            Ok(other) => {
                log::warn!("unexpected window layout: {other}");
                Vec::new()
            }
            Err(err) => {
                log::warn!("could not read the window layout: {err}");
                Vec::new()
            }
        };
        Ok(wins
            .iter()
            .filter_map(|w| {
                let w = w.as_array()?;
                let num = |i: usize| w.get(i).and_then(Value::as_i64);
                Some((
                    Handle(num(0)?),
                    num(1)?.max(0) as u64,
                    num(2)?.max(0) as u64,
                ))
            })
            .collect())
    }

    /// Have the server drop the windows' grids, so the UI that attaches
    /// next gets new ones, drawn in full. With a UI attached that doesn't
    /// use `ext_multigrid`, Neovim draws everything into the global grid and
    /// drops them, so attach one on a second connection, let it draw, and
    /// detach it. (Floats keep theirs: see [`WINDOW_LAYOUT_LUA`].)
    ///
    /// Skipped while another UI is attached: Neovim uses multigrid only if
    /// every UI does, so the helper would take that UI's grids away too, and
    /// it would never be told where the new ones go.
    ///
    /// Delete this, and [`GRIDS_RESENT_ON_ATTACH`], once [`MIN_VERSION`] has
    /// neovim/neovim#42667.
    async fn renew_window_grids(&self, size: (u64, u64)) -> Result<(), RpcError> {
        let Some(addr) = &self.server else {
            return Ok(());
        };
        let uis = self
            .exec_lua("return #vim.api.nvim_list_uis()", vec![])
            .await?;
        if uis.as_u64() != Some(0) {
            return Ok(());
        }
        Self::renew_server_grids(addr, size).await
    }

    #[cfg(unix)]
    async fn renew_server_grids(addr: &str, (width, height): (u64, u64)) -> Result<(), RpcError> {
        let (helper, notifications) = Self::connect(addr)?;
        let plain = UiOptions {
            rgb: true,
            ext_linegrid: true,
            ext_multigrid: false,
            ext_hlstate: false,
            ext_cmdline: false,
            ext_popupmenu: false,
            ext_messages: false,
            ext_tabline: false,
        };
        helper.ui_attach(width, height, &plain).await?;
        // Done drawing once this returns.
        helper.command("redraw").await?;
        helper.client.request("nvim_ui_detach", vec![]).await?;
        drop(notifications);
        Ok(())
    }

    #[cfg(not(unix))]
    async fn renew_server_grids(_addr: &str, _size: (u64, u64)) -> Result<(), RpcError> {
        Ok(())
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub async fn get_api_info(&self) -> Result<ApiInfo, RpcError> {
        let info = self.client.request("nvim_get_api_info", vec![]).await?;
        let info = parse_api_info(&info)
            .ok_or_else(|| RpcError::UnexpectedResponse(format!("nvim_get_api_info: {info}")))?;
        self.channel.store(info.channel_id, Ordering::Relaxed);
        Ok(info)
    }

    /// Our channel id, asking Neovim the first time.
    async fn channel_id(&self) -> Result<u64, RpcError> {
        match self.channel.load(Ordering::Relaxed) {
            0 => Ok(self.get_api_info().await?.channel_id),
            id => Ok(id),
        }
    }

    pub async fn ui_attach(
        &self,
        width: u64,
        height: u64,
        opts: &UiOptions,
    ) -> Result<(), RpcError> {
        self.client
            .request(
                "nvim_ui_attach",
                vec![width.into(), height.into(), opts.to_value()],
            )
            .await
            .map(drop)
    }

    /// Let the user's config talk to us. Call before `ui_attach`: with
    /// `--embed`, Neovim sources init.lua only once a UI attaches, so this runs
    /// first. It sets `g:neovim_gpui_running`, and on `VimEnter` (after the
    /// config and plugins have loaded) sends [`CONFIG_NOTIFICATION`] with the
    /// contents of `g:neovim_gpui`. At that point it also adds the default GUI
    /// shortcuts (Cmd+S, Cmd+V, zoom, ...) to keys nothing else has mapped,
    /// unless `g:neovim_gpui.default_mappings` is false.
    /// `channel` is ours, from [`Neovim::get_api_info`].
    pub async fn install_config_hook(&self, channel: u64) -> Result<(), RpcError> {
        self.exec_lua(
            CONFIG_HOOK_LUA,
            vec![
                channel.into(),
                CONFIG_NOTIFICATION.into(),
                ZOOM_NOTIFICATION.into(),
                std::env::consts::OS.into(),
                STATE_NOTIFICATION.into(),
                VIEW_NOTIFICATION.into(),
                UI_NOTIFICATION.into(),
                Value::Map(
                    RUNTIME
                        .iter()
                        .map(|(name, source)| ((*name).into(), (*source).into()))
                        .collect(),
                ),
                HOVER_NOTIFICATION.into(),
                self.is_shared().into(),
                plugins_dir()
                    .map(|d| d.to_string_lossy().into_owned().into())
                    .unwrap_or(Value::Nil),
                self.environment()
                    .as_ref()
                    .map(environment_value)
                    .unwrap_or(Value::Nil),
            ],
        )
        .await
        .map(drop)
    }

    /// Run `code`, a call into [`SCROLL_LUA`], defining it first if needed.
    async fn exec_scroll(&self, code: &str, args: Vec<Value>) -> Result<Value, RpcError> {
        if !self.scroll_defined.load(Ordering::Relaxed) {
            self.exec_lua(SCROLL_LUA, Vec::new()).await?;
            self.scroll_defined.store(true, Ordering::Relaxed);
        }
        self.exec_lua(code, args).await
    }

    /// Scroll window `win` by `rows` lines (positive is down) without moving
    /// the cursor unless it would leave the view, like `<C-e>`/`<C-y>`. Works
    /// in any mode. Returns how many lines it actually scrolled, which is
    /// fewer at the top or bottom of the buffer.
    pub async fn scroll_window(&self, win: Handle, rows: i64) -> Result<i64, RpcError> {
        let done = self
            .exec_scroll(
                "return _neovim_gpui_scroll.window(...)",
                vec![
                    win.0.into(),
                    rows.into(),
                    self.channel_id().await?.into(),
                    SCROLLED_NOTIFICATION.into(),
                ],
            )
            .await?;
        Ok(done.as_i64().unwrap_or(0))
    }

    /// Scroll window `win` sideways by `cols` columns (positive is right),
    /// like `zl`/`zh`. Returns how far it actually scrolled (nothing with
    /// 'wrap' set) and the window's text offset: the width of the number,
    /// sign and fold columns, which don't scroll. If it scrolled, a
    /// [`SCROLLED_NOTIFICATION`] says so first, just before the redraw.
    pub async fn scroll_window_sideways(
        &self,
        win: Handle,
        cols: i64,
    ) -> Result<(i64, u64), RpcError> {
        let result = self
            .exec_scroll(
                "return _neovim_gpui_scroll.sideways(...)",
                vec![
                    win.0.into(),
                    cols.into(),
                    self.channel_id().await?.into(),
                    SCROLLED_NOTIFICATION.into(),
                ],
            )
            .await?;
        let field = |i: usize| match &result {
            Value::Array(a) => a.get(i).and_then(Value::as_i64).unwrap_or(0),
            _ => 0,
        };
        Ok((field(0), field(1).max(0) as u64))
    }

    /// Resize the global grid (and with it Neovim's notion of the screen).
    pub async fn ui_try_resize(&self, width: u64, height: u64) -> Result<(), RpcError> {
        self.client
            .request("nvim_ui_try_resize", vec![width.into(), height.into()])
            .await
            .map(drop)
    }

    /// Resize one grid: how the GUI sizes an external window.
    pub async fn ui_try_resize_grid(
        &self,
        grid: u64,
        width: u64,
        height: u64,
    ) -> Result<(), RpcError> {
        self.client
            .request(
                "nvim_ui_try_resize_grid",
                vec![grid.into(), width.into(), height.into()],
            )
            .await
            .map(drop)
    }

    /// Send keys as typed by the user, in `nvim_input` notation (e.g. `<C-w>`).
    pub async fn input(&self, keys: &str) -> Result<u64, RpcError> {
        let n = self.client.request("nvim_input", vec![keys.into()]).await?;
        Ok(n.as_u64().unwrap_or(0))
    }

    /// Fire-and-forget versions of the input calls, for the UI thread. They're
    /// sent as notifications, so they never wait on Neovim, and their order is
    /// preserved because every message goes through the same pipe. Errors come
    /// back as `nvim_error_event` notifications.
    pub fn send_input(&self, keys: &str) -> Result<(), RpcError> {
        self.client.notify("nvim_input", vec![keys.into()])
    }

    /// `nvim_input_mouse`. With `ext_multigrid`, `grid` is the grid under the
    /// pointer and `row`/`col` are relative to it.
    pub fn send_mouse(
        &self,
        button: &str,
        action: &str,
        modifiers: &str,
        grid: u64,
        row: u64,
        col: u64,
    ) -> Result<(), RpcError> {
        self.client.notify(
            "nvim_input_mouse",
            vec![
                button.into(),
                action.into(),
                modifiers.into(),
                grid.into(),
                row.into(),
                col.into(),
            ],
        )
    }

    /// Tell Neovim where the GUI drew the completion menu, in cells of the
    /// global grid (`nvim_ui_pum_set_bounds`), so `pum_getpos()` and
    /// `CompleteChanged` report it, and show the selected item's
    /// documentation beside it (see `neovim_gpui.pum`).
    pub fn pum_set_bounds(&self, bounds: PumBounds) -> Result<(), RpcError> {
        let PumBounds {
            width,
            height,
            row,
            col,
        } = bounds;
        let cells: Vec<Value> = [width, height, row, col]
            .into_iter()
            .map(|n| Value::from(n as f64))
            .collect();
        self.client
            .notify("nvim_ui_pum_set_bounds", cells.clone())?;
        self.client.notify(
            "nvim_exec_lua",
            vec![
                "require('neovim_gpui.pum').bounds(...)".into(),
                Value::Array(cells),
            ],
        )
    }

    /// Show a warning in Neovim's message area (and `:messages`).
    pub fn echo_warning(&self, message: &str) -> Result<(), RpcError> {
        self.echo(message, "WarningMsg", Value::Map(Vec::new()))
    }

    /// Show an error in Neovim's message area (and `:messages`), as a
    /// failed command does.
    pub fn echo_error(&self, message: &str) -> Result<(), RpcError> {
        self.echo(
            message,
            "ErrorMsg",
            Value::Map(vec![("err".into(), true.into())]),
        )
    }

    fn echo(&self, message: &str, group: &str, opts: Value) -> Result<(), RpcError> {
        let chunk = Value::Array(vec![message.into(), group.into()]);
        self.client.notify(
            "nvim_echo",
            vec![Value::Array(vec![chunk]), true.into(), opts],
        )
    }

    /// Tell Neovim whether the GUI has focus, for `FocusGained`/`FocusLost`.
    pub fn send_focus(&self, gained: bool) -> Result<(), RpcError> {
        self.client.notify("nvim_ui_set_focus", vec![gained.into()])
    }

    /// Change a UI option after attaching, e.g. turn `ext_messages` off.
    pub async fn set_ui_option(&self, name: &str, value: bool) -> Result<(), RpcError> {
        self.client
            .request("nvim_ui_set_option", vec![name.into(), value.into()])
            .await
            .map(drop)
    }

    /// Run Lua in Neovim and return its result.
    pub async fn exec_lua(&self, code: &str, args: Vec<Value>) -> Result<Value, RpcError> {
        self.client
            .request("nvim_exec_lua", vec![code.into(), Value::Array(args)])
            .await
    }

    /// Run Lua in Neovim without waiting for it to finish, e.g. to tell a
    /// plugin about a click. Errors come back as `nvim_error_event`.
    pub fn notify_lua(&self, code: &str, args: Vec<Value>) -> Result<(), RpcError> {
        self.client
            .notify("nvim_exec_lua", vec![code.into(), Value::Array(args)])
    }

    pub async fn command(&self, command: &str) -> Result<(), RpcError> {
        self.client
            .request("nvim_command", vec![command.into()])
            .await
            .map(drop)
    }
}

impl Drop for Neovim {
    fn drop(&mut self) {
        // Neovim exits on its own when stdin closes, but don't leave it orphaned if
        // the reader thread is still holding the pipe open.
        if self.owns_server.load(Ordering::Relaxed) {
            let _ = self.client.notify("nvim_command", vec!["qall!".into()]);
        }
        if let Ok(Some(child)) = self.child.get_mut()
            && matches!(child.try_wait(), Ok(None))
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn parse_api_info(info: &Value) -> Option<ApiInfo> {
    let parts = info.as_array()?;
    let channel_id = parts.first()?.as_u64()?;
    let meta = parts.get(1)?.as_map()?;
    let version = meta
        .iter()
        .find(|(k, _)| k.as_str() == Some("version"))?
        .1
        .as_map()?;
    let field = |name: &str| {
        version
            .iter()
            .find(|(k, _)| k.as_str() == Some(name))
            .and_then(|(_, v)| v.as_u64())
    };
    Some(ApiInfo {
        channel_id,
        version: Version {
            major: field("major")?,
            minor: field("minor")?,
            patch: field("patch")?,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_extensions_come_from_the_lua() {
        let params = [
            Value::Map(vec![]),
            Value::Array(vec!["ext_messages".into(), "ext_bogus".into(), 1.into()]),
        ];
        assert_eq!(config_disabled_extensions(&params), ["ext_messages"]);
        // An older runtime sent the config alone.
        assert!(config_disabled_extensions(&params[..1]).is_empty());
    }

    fn state(name: &str, buftype: &str, label: &str) -> BufferState {
        let home = std::env::var("HOME").unwrap_or_default();
        BufferState {
            name: name.replace('~', &home),
            buftype: buftype.into(),
            label: label.into(),
            cwd: format!("{home}/proj"),
            ..Default::default()
        }
    }

    #[test]
    fn files_are_titled_by_name_and_folder() {
        if std::env::var("HOME").map_or(true, |h| h.is_empty() || h == "/") {
            return;
        }
        assert_eq!(
            state("~/proj/src/lib.rs", "", "lib.rs").title(),
            "lib.rs \u{2014} ~/proj/src"
        );
        assert_eq!(state("/etc/hosts", "", "").title(), "hosts \u{2014} /etc");
        assert_eq!(state("", "", "[No Name]").title(), "[No Name]");
    }

    #[test]
    fn urls_with_a_path_on_disk_are_titled_like_files() {
        let tmp = std::env::temp_dir().join(format!("nvim-ui-title-{}", std::process::id()));
        let app = tmp.join("proj/crates/app");
        std::fs::create_dir_all(&app).unwrap();
        let tmp_s = tmp.to_string_lossy().into_owned();
        let t = |name: &str, buftype: &str, label: &str, path: &str| {
            BufferState {
                name: name.into(),
                buftype: buftype.into(),
                label: label.into(),
                path: path.replace("$T", &tmp_s),
                cwd: "/elsewhere".into(),
                ..Default::default()
            }
            .title()
        };
        // oil's folder: the folder it's in.
        assert_eq!(
            t("oil:///x/", "acwrite", "app", "$T/proj/crates/app"),
            format!("app \u{2014} {tmp_s}/proj/crates")
        );
        // A revision of a work-tree file that's gone: the working folder.
        assert_eq!(
            t(
                "fugitive:///x/.git//0/gone.rs",
                "",
                "gone.rs (index)",
                "$T/proj/gone.rs"
            ),
            "gone.rs (index) \u{2014} /elsewhere"
        );
        // A terminal: its own folder.
        assert_eq!(
            t("term://x//1:sh", "terminal", "sh", "$T/proj"),
            format!("sh \u{2014} {tmp_s}/proj")
        );
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn urls_and_terminals_are_titled_like_their_tabs() {
        if std::env::var("HOME").map_or(true, |h| h.is_empty() || h == "/") {
            return;
        }
        let t = |name, buftype, label| state(name, buftype, label).title();
        assert_eq!(
            t("fugitive:///w/proj/.git//", "nowrite", "Git"),
            "Git \u{2014} ~/proj"
        );
        assert_eq!(
            t(
                "fugitive:///w/proj/.git//0/src/menu.rs",
                "",
                "menu.rs (index)"
            ),
            "menu.rs (index) \u{2014} ~/proj"
        );
        assert_eq!(
            t(
                "diffview:///panels/0/DiffviewFilePanel",
                "nofile",
                "Changed files"
            ),
            "Changed files \u{2014} ~/proj"
        );
        assert_eq!(
            t("oil:///w/proj/src/", "acwrite", "src"),
            "src \u{2014} ~/proj"
        );
        assert_eq!(
            t("term://~/proj//42:sh", "terminal", "sh"),
            "sh \u{2014} ~/proj"
        );
        // Before the runtime has named it.
        assert_eq!(
            t("term://~/proj//42:sh", "terminal", ""),
            "Terminal \u{2014} ~/proj"
        );
        assert_eq!(
            t("oil:///w/proj/", "acwrite", ""),
            "oil:///w/proj/ \u{2014} ~/proj"
        );
        assert_eq!(
            t("", "quickfix", "Quickfix list (References)"),
            "Quickfix list (References) \u{2014} ~/proj"
        );
        assert_eq!(t("", "quickfix", ""), "[No Name]");
        assert_eq!(t("", "nofile", "[No Name]"), "[No Name]");
    }

    #[test]
    fn bundled_plugins_unpack_once_and_replace_older_builds() {
        let base = std::env::temp_dir().join(format!("nvim-ui-plugins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("plugins-old")).unwrap();
        let dir = super::unpack_plugins(&base).unwrap();
        assert!(dir.join("lua/gpui/tasks/init.lua").is_file());
        assert!(dir.join("lua/gpui/agent/mcp/bridge.lua").is_file());
        assert!(
            !base.join("plugins-old").exists(),
            "older builds' plugins are removed"
        );
        // The second time it's there already.
        let marker = dir.join("lua/gpui/tasks/init.lua");
        std::fs::write(&marker, "-- left alone").unwrap();
        assert_eq!(super::unpack_plugins(&base).unwrap(), dir);
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "-- left alone");
        std::fs::remove_dir_all(&base).unwrap();
    }
}
