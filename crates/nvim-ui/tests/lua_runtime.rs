//! The Lua side of the plugin API (`require("neovim_gpui")`) against a real
//! `nvim --embed`: what plugins send arrives as ops the GUI can decode, and
//! the GUI's calls back (`_event`, `_load`, ...) reach the plugin.
//!
//! Skipped (with a message) when no `nvim` binary is available.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use futures::executor::block_on;
use gui_model::model::{Change, Models};
use gui_model::protocol::{Element, Op, spans_text};
use nvim_ui::{Neovim, Notification, SpawnConfig, UiOptions};
use rmpv::Value;

struct Gui {
    nvim: Neovim,
    rx: async_channel::Receiver<Notification>,
}

fn start() -> Option<Gui> {
    start_with(Vec::new())
}

fn start_with(env: Vec<(std::ffi::OsString, std::ffi::OsString)>) -> Option<Gui> {
    start_config(SpawnConfig {
        env,
        ..Default::default()
    })
}

/// Start Neovim in `dir` with `args` after `--clean -n`, as `neovim-gpui
/// <args>` run there would.
fn start_in(dir: &std::path::Path, args: &[&str]) -> Option<Gui> {
    start_config(SpawnConfig {
        args: args.iter().map(Into::into).collect(),
        cwd: Some(dir.into()),
        ..Default::default()
    })
}

fn start_config(mut config: SpawnConfig) -> Option<Gui> {
    let mut args: Vec<std::ffi::OsString> = vec!["--clean".into(), "-n".into()];
    args.append(&mut config.args);
    config.args = args;
    let (nvim, rx) = match Neovim::spawn(&config) {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("skipping: {err}");
            return None;
        }
    };
    let info = block_on(nvim.get_api_info()).expect("api info");
    block_on(nvim.install_config_hook(info.channel_id)).expect("hook");
    block_on(nvim.ui_attach(80, 24, &UiOptions::default())).expect("ui_attach");
    let gui = Gui { nvim, rx };
    // The runtime's own items (the folder in the title bar) come first.
    gui.ops_until(|ops| {
        ops.iter()
            .any(|op| matches!(op, Op::Status(s) if s.id == "project"))
    });
    Some(gui)
}

impl Gui {
    fn lua(&self, code: &str) -> Value {
        block_on(self.nvim.exec_lua(code, vec![])).expect(code)
    }

    fn call_lua(&self, code: &str, args: Vec<Value>) -> Value {
        block_on(self.nvim.exec_lua(code, args)).expect(code)
    }

    /// Call one of the runtime's functions, as the GUI does.
    fn call(&self, function: &str, args: Vec<Value>) {
        block_on(
            self.nvim
                .exec_lua(&format!("require('neovim_gpui').{function}(...)"), args),
        )
        .expect(function);
    }

    /// Ops from `neovim_gpui.ui` notifications until `done` has seen what it
    /// wants. Each notification is one batch.
    fn ops_until(&self, mut done: impl FnMut(&[Op]) -> bool) -> Vec<Vec<Op>> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut batches = Vec::new();
        let mut all = Vec::new();
        while Instant::now() < deadline {
            match self.rx.try_recv() {
                Ok(n) if n.method == nvim_ui::UI_NOTIFICATION => {
                    let Some(Value::Array(raw)) = n.params.first() else {
                        panic!("bad ui notification {:?}", n.params);
                    };
                    let ops: Vec<Op> = raw
                        .iter()
                        .map(|v| Op::decode(v).unwrap_or_else(|| panic!("undecodable op {v}")))
                        .collect();
                    all.extend(ops.iter().cloned());
                    batches.push(ops);
                    if done(&all) {
                        return batches;
                    }
                }
                Ok(_) => {}
                Err(async_channel::TryRecvError::Empty) => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(async_channel::TryRecvError::Closed) => panic!("neovim exited"),
            }
        }
        panic!("timed out; got {all:#?}");
    }
}

impl Gui {
    /// Whatever ops arrive in the next `ms` milliseconds.
    fn ops_for(&self, ms: u64) -> Vec<Op> {
        let deadline = Instant::now() + Duration::from_millis(ms);
        let mut ops = Vec::new();
        while Instant::now() < deadline {
            match self.rx.try_recv() {
                Ok(n) if n.method == nvim_ui::UI_NOTIFICATION => {
                    if let Some(Value::Array(raw)) = n.params.first() {
                        ops.extend(raw.iter().filter_map(Op::decode));
                    }
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        ops
    }
}

fn find_button(el: &Element) -> Option<(&str, u64)> {
    match el {
        Element::Button {
            label,
            on_click: Some(h),
            ..
        } => Some((label.first().map_or("", |s| s.text.as_str()), *h)),
        Element::Col(c) | Element::Row(c) => c.children.iter().find_map(find_button),
        Element::Section { body, .. } => body.children.iter().find_map(find_button),
        _ => None,
    }
}

fn tree_of<'a>(ops: &'a [Op], widget: &str) -> Option<&'a Element> {
    ops.iter().rev().find_map(|op| match op {
        Op::Tree { id, tree, .. } if id == widget => Some(tree),
        _ => None,
    })
}

#[test]
fn a_widget_renders_and_its_button_calls_back() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"
        local gui = require("neovim_gpui")
        _G.clicks = 0
        local w
        w = gui.widget({
          id = "test", title = "Test",
          render = function()
            return gui.col({
              gui.text({ { "Clicks: ", "Comment" }, { tostring(clicks) } }),
              gui.button({ label = "Add", on_click = function() clicks = clicks + 1; w:render() end }),
            })
          end,
        })
        "#,
    );
    let batches = gui.ops_until(|ops| tree_of(ops, "test").is_some());
    let ops: Vec<Op> = batches.concat();
    let spec = ops
        .iter()
        .find_map(|op| match op {
            Op::Widget(s) => Some(s),
            _ => None,
        })
        .expect("widget op");
    assert_eq!(spec.id, "test");
    // The highlight group the text uses comes along, so the GUI can draw it.
    assert!(
        ops.iter()
            .any(|op| matches!(op, Op::Theme(g) if g.contains_key("Comment"))),
        "no theme op in {ops:#?}"
    );
    // Everything the plugin did in one go arrives as one notification
    // (startup's own ops, such as the tab list, may come before it).
    let widget_batches = batches
        .iter()
        .filter(|b| {
            b.iter()
                .any(|op| matches!(op, Op::Widget(_) | Op::Tree { .. }))
        })
        .count();
    assert_eq!(widget_batches, 1, "{batches:#?}");

    let (label, handler) = find_button(tree_of(&ops, "test").unwrap()).expect("button");
    assert_eq!(label, "Add");
    gui.call("_event", vec![handler.into(), Value::Nil]);
    let ops = gui.ops_until(|ops| tree_of(ops, "test").is_some()).concat();
    let Element::Col(c) = tree_of(&ops, "test").unwrap() else {
        panic!("expected a col");
    };
    let Element::Text { spans, .. } = &c.children[0] else {
        panic!("expected text");
    };
    assert_eq!(spans_text(spans), "Clicks: 1");
    assert_eq!(gui.lua("return clicks"), Value::from(1));

    // An event already on its way when the tree changed still lands: the
    // old handlers stay until the window has drawn a newer tree.
    gui.call("_event", vec![handler.into(), Value::Nil]);
    assert_eq!(gui.lua("return clicks"), Value::from(2));
    let ops = gui.ops_until(|ops| tree_of(ops, "test").is_some()).concat();
    let generation = ops
        .iter()
        .rev()
        .find_map(|op| match op {
            Op::Tree { id, generation, .. } if id == "test" => *generation,
            _ => None,
        })
        .expect("a generation");
    // Once it says so, handlers two renders old are released: the stale
    // id does nothing.
    gui.call("_applied", vec!["test".into(), generation.into()]);
    gui.call("_event", vec![handler.into(), Value::Nil]);
    assert_eq!(gui.lua("return clicks"), Value::from(2));
}

#[test]
fn list_models_send_small_diffs() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"
        local gui = require("neovim_gpui")
        _G.list = gui.list_model()
        local items = {}
        for i = 1, 5000 do items[i] = { key = i, text = "item " .. i } end
        list:set(items)
        "#,
    );
    let mut models = Models::default();
    let ops = gui
        .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Model(_))))
        .concat();
    for op in ops {
        if let Op::Model(m) = op {
            models.apply(m);
        }
    }
    let id = gui.lua("return list.id").as_u64().unwrap();
    assert_eq!(models.trees[&id].len(), 5000);

    // The same keys with one item changed: an update, not the whole list.
    gui.lua(
        r#"
        local items = {}
        for i = 1, 5000 do items[i] = { key = i, text = "item " .. i } end
        items[42].text = "changed"
        list:set(items)
        "#,
    );
    let ops = gui
        .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Model(_))))
        .concat();
    let Some(Op::Model(m)) = ops.iter().find(|op| matches!(op, Op::Model(_))) else {
        unreachable!()
    };
    assert_eq!(m.changes.len(), 1, "{:?}", m.changes);
    assert!(matches!(&m.changes[0], Change::Update(item) if item.key == "42"));
    models.apply(m.clone());
    assert_eq!(
        spans_text(&models.trees[&id].item("42").unwrap().text),
        "changed"
    );

    // Appends and removals in one tick coalesce into one model op.
    gui.lua(
        r#"
        list:append({ { key = "new", text = "new" } })
        list:remove(1)
        "#,
    );
    let ops = gui
        .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Model(_))))
        .concat();
    let model_ops: Vec<_> = ops.iter().filter(|op| matches!(op, Op::Model(_))).collect();
    assert_eq!(model_ops.len(), 1);
    if let Op::Model(m) = model_ops[0] {
        models.apply(m.clone());
    }
    let tree = models.trees.get_mut(&id).unwrap();
    assert_eq!(tree.len(), 5000);
    let rows = tree.rows();
    assert_eq!(rows.first().unwrap().key, "2");
    assert_eq!(rows.last().unwrap().key, "new");
}

#[test]
fn trees_load_children_when_expanded() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"
        local gui = require("neovim_gpui")
        _G.asked = {}
        _G.tree = gui.tree_model({
          load = function(key, done)
            table.insert(asked, key)
            vim.schedule(function()
              done({ { key = key .. "/a", text = "a" }, { key = key .. "/b", text = "b", has_children = true } })
            end)
          end,
        })
        tree:set({ { key = "src", text = "src", has_children = true }, { key = "README", text = "README" } })
        "#,
    );
    let mut models = Models::default();
    let id = gui.lua("return tree.id").as_u64().unwrap();
    for op in gui
        .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Model(_))))
        .concat()
    {
        if let Op::Model(m) = op {
            models.apply(m);
        }
    }
    assert_eq!(models.trees[&id].len(), 2);

    // The user expands "src": the GUI asks Lua for its children.
    let load = models
        .trees
        .get_mut(&id)
        .unwrap()
        .set_expanded("src", true)
        .load;
    assert_eq!(load, ["src"]);
    gui.call("_load", vec![id.into(), "src".into()]);
    for op in gui
        .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Model(_))))
        .concat()
    {
        if let Op::Model(m) = op {
            models.apply(m);
        }
    }
    assert_eq!(gui.lua("return asked[1]"), Value::from("src"));
    let tree = models.trees.get_mut(&id).unwrap();
    let keys: Vec<_> = tree
        .rows()
        .iter()
        .map(|r| (r.key.clone(), r.depth))
        .collect();
    assert_eq!(
        keys,
        [
            ("src".to_string(), 0),
            ("src/a".to_string(), 1),
            ("src/b".to_string(), 1),
            ("README".to_string(), 0),
        ]
    );
}

#[test]
fn status_items_update_and_go_away() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"
        local gui = require("neovim_gpui")
        _G.hits = 0
        _G.item = gui.status_item({ id = "branch",
          content = { icon = "x", text = "main", on_click = function() hits = hits + 1 end } })
        "#,
    );
    let ops = gui
        .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Status(_))))
        .concat();
    let Some(Op::Status(spec)) = ops.iter().find(|op| matches!(op, Op::Status(_))) else {
        unreachable!()
    };
    assert_eq!(spec.id, "branch");
    assert_eq!(spans_text(&spec.text), "main");
    gui.call("_event", vec![spec.on_click.unwrap().into(), Value::Nil]);
    assert_eq!(gui.lua("return hits"), Value::from(1));

    gui.lua(r#"item:set({ text = "dev" }); item:remove()"#);
    let ops = gui
        .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Unstatus(_))))
        .concat();
    assert!(matches!(ops.last(), Some(Op::Unstatus(id)) if id == "branch"));
}

#[test]
fn errors_in_callbacks_are_reported_not_fatal() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"
        local gui = require("neovim_gpui")
        _G.item = gui.status_item({ id = "boom",
          content = { text = "x", on_click = function() error("kaboom") end } })
        "#,
    );
    let ops = gui
        .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Status(_))))
        .concat();
    let Some(Op::Status(spec)) = ops.iter().find(|op| matches!(op, Op::Status(_))) else {
        unreachable!()
    };
    gui.call("_event", vec![spec.on_click.unwrap().into(), Value::Nil]);
    // Neovim is still fine.
    assert_eq!(gui.lua("return 1 + 1"), Value::from(2));
}

#[test]
fn gpui_command_focuses_widgets() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"local gui = require("neovim_gpui")
        gui.widget({ id = "files", title = "Files" })
        gui.layout({ bottom = { "files" } })"#,
    );
    gui.ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Layout(_))));
    block_on(gui.nvim.command("Gpui focus files")).expect("focus");
    block_on(gui.nvim.command("Gpui toggle right")).expect("toggle");
    let ops: Vec<Op> = gui
        .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Dock { .. })))
        .concat()
        .into_iter()
        .filter(|op| !matches!(op, Op::Shortcuts { .. }))
        .collect();
    assert_eq!(
        ops,
        [
            Op::Focus {
                id: "files".into(),
                to: gui_model::protocol::FocusTo::Normal
            },
            Op::Dock {
                action: "toggle".into(),
                side: gui_model::layout::Side::Right
            },
        ]
    );
    let completions = gui.lua("return vim.fn.getcompletion('Gpui focus f', 'cmdline')");
    assert_eq!(completions, Value::Array(vec!["files".into()]));
}

/// `:Gpui focus` on a panel that isn't there says why: a bundled one that
/// isn't set up gets a warning saying how, anything else an error with the
/// closest id.
#[test]
fn gpui_focus_explains_missing_panels() {
    let Some(gui) = start() else { return };
    let said = gui.lua(
        r#"require("neovim_gpui").widget({ id = "files", title = "Files" })
        local said = {}
        local notify = vim.notify
        vim.notify = function(msg, level) said[#said + 1] = { msg, level } end
        for _, id in ipairs({ "file-tree", "debug.console", "file_tree", "filez", "nothing-like-it" }) do
          vim.cmd("Gpui focus " .. id)
        end
        vim.notify = notify
        return said"#,
    );
    let note = |msg: &str, level: i64| Value::Array(vec![msg.into(), level.into()]);
    let (warn, error) = (3, 4);
    assert_eq!(
        said,
        Value::Array(vec![
            note(
                r#"neovim-gpui: the "file-tree" panel isn't set up. Call require("gpui.file_tree").setup() and add it to your layout (:help neovim-gpui-bundled)"#,
                warn
            ),
            note(
                r#"neovim-gpui: the "debug.console" panel isn't set up. Call require("gpui.debug").setup() and add it to your layout (:help neovim-gpui-bundled)"#,
                warn
            ),
            note(
                r#"neovim-gpui: no panel "file_tree". Did you mean "file-tree"?"#,
                error
            ),
            note(
                r#"neovim-gpui: no panel "filez". Did you mean "files"?"#,
                error
            ),
            note(r#"neovim-gpui: no panel "nothing-like-it"."#, error),
        ])
    );
}

/// Ctrl+W at the edge of Neovim's windows goes on into the docks, and a
/// key mapped to a dock's or widget's <Plug> shows in its tooltip.
#[test]
fn ctrl_w_reaches_the_docks_and_shortcuts_are_reported() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"local gui = require("neovim_gpui")
        vim.g.mapleader = " "
        gui.widget({ id = "files", title = "Files" })
        gui.layout({ left = { "files" } })
        vim.keymap.set("n", "<Leader>e", "<Plug>(gpui-focus-files)")
        vim.keymap.set("n", "<Leader>b", "<Cmd>Gpui toggle bottom<CR>")
        vim.keymap.set("n", "<Leader>ff", "<Plug>(gpui-focus-files)")
        vim.keymap.set("n", "<C-n>", "<Plug>(gpui-toggle-bottom)")
        vim.cmd("vsplit")"#,
    );
    let ops = gui
        .ops_until(|ops| {
            ops.iter().any(
                |op| matches!(op, Op::Shortcuts { keys, .. } if keys.contains_key("focus-files")),
            )
        })
        .concat();
    let Some(Op::Shortcuts {
        keys,
        mapped,
        timeoutlen,
        ..
    }) = ops
        .iter()
        .rev()
        .find(|op| matches!(op, Op::Shortcuts { .. }))
    else {
        unreachable!()
    };
    assert_eq!(keys["focus-files"], "<Space>e");
    assert_eq!(keys["toggle-bottom"], "<C-N>");
    // Every key for an action, which a panel runs (#369).
    for key in ["<Space>e", "<Space>ff", "<Space>b", "<C-N>"] {
        assert!(mapped.iter().any(|k| k == key), "{key} in {mapped:?}");
    }
    // How long a panel waits for the `e` of <Space>e (#335).
    assert_eq!(*timeoutlen, Some(1000));
    let wincmd = |keys: &str| {
        block_on(gui.nvim.input(keys)).expect("input");
        gui.ops_for(300)
            .into_iter()
            .filter(|op| matches!(op, Op::Wincmd { .. }))
            .collect::<Vec<_>>()
    };
    // The left window of two: left of it is the dock.
    assert_eq!(
        wincmd("<C-w>h"),
        [Op::Wincmd {
            dir: "h".into(),
            widget: None
        }]
    );
    // To the right window, then past it.
    assert_eq!(wincmd("<C-w>l"), []);
    assert_eq!(gui.lua("return vim.fn.winnr()"), Value::from(2));
    assert_eq!(
        wincmd("<C-w><C-l>"),
        [Op::Wincmd {
            dir: "l".into(),
            widget: None
        }]
    );
    // With a count, it's Neovim's.
    assert_eq!(wincmd("2<C-w>h"), []);
    assert_eq!(gui.lua("return vim.fn.winnr()"), Value::from(1));
    // From Visual mode, into a split: Visual mode ends, as Neovim's
    // v_CTRL-W does.
    gui.lua("vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'a', 'b', 'c' })");
    assert_eq!(wincmd("Vj<C-w>l"), []);
    assert_eq!(gui.lua("return vim.fn.winnr()"), Value::from(2));
    assert_eq!(gui.lua("return vim.fn.mode()"), Value::from("n"));
    // At the edge, into the dock: the selection stays for the panel.
    assert_eq!(
        wincmd("Vj<C-w>l"),
        [Op::Wincmd {
            dir: "l".into(),
            widget: None
        }]
    );
    assert_eq!(gui.lua("return vim.fn.mode()"), Value::from("V"));
    assert_eq!(gui.lua("return vim.fn.line('v')"), Value::from(1));
    assert_eq!(gui.lua("return vim.fn.line('.')"), Value::from(2));
    // And back again from that selection (Escape in the panel leaves it).
    assert_eq!(
        wincmd("<C-w><C-l>"),
        [Op::Wincmd {
            dir: "l".into(),
            widget: None
        }]
    );
    assert_eq!(gui.lua("return vim.fn.mode()"), Value::from("V"));
}

/// Every Normal-mode mapping of one Ctrl or Alt chord is reported, of any
/// kind, for a panel to run (#375); and gui.wincmd() with a panel's
/// keyboard moves from that panel, as its own Ctrl+W does, not through the
/// editor's windows.
#[test]
fn chord_mappings_are_reported_and_wincmd_moves_from_a_focused_panel() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"local gui = require("neovim_gpui")
        gui.widget({ id = "files", title = "Files" })
        gui.layout({ left = { "files" } })
        local function nav() gui.wincmd("l") end
        vim.keymap.set("n", "<C-l>", nav)
        vim.keymap.set("n", "<M-x>", "<Cmd>echo<CR>")
        vim.keymap.set("n", "<C-S-Tab>", nav)
        vim.keymap.set("n", "<D-y>", nav)
        vim.keymap.set("n", "<C-x><C-y>", nav)
        vim.keymap.set("n", "<Space>y", nav)
        vim.keymap.set("i", "<C-y>", nav)
        vim.cmd("vsplit")
        gui._shortcuts_changed()"#,
    );
    let ops = gui
        .ops_until(|ops| {
            ops.iter().any(
                |op| matches!(op, Op::Shortcuts { chords, .. } if chords.iter().any(|c| c == "<M-x>")),
            )
        })
        .concat();
    let Some(Op::Shortcuts { chords, .. }) = ops
        .iter()
        .rev()
        .find(|op| matches!(op, Op::Shortcuts { .. }))
    else {
        unreachable!()
    };
    for key in ["<C-L>", "<M-x>", "<C-S-Tab>"] {
        assert!(chords.iter().any(|k| k == key), "{key} in {chords:?}");
    }
    for key in ["<D-y>", "<C-X><C-Y>", "<Space>y", "<C-Y>"] {
        assert!(!chords.iter().any(|k| k == key), "{key} not in {chords:?}");
    }

    let wincmd = |keys: &str| {
        block_on(gui.nvim.input(keys)).expect("input");
        gui.ops_for(300)
            .into_iter()
            .filter(|op| matches!(op, Op::Wincmd { .. }))
            .collect::<Vec<_>>()
    };
    // In the left window of two, from the editor: Neovim's move.
    gui.lua("vim.cmd.wincmd('h')");
    assert_eq!(wincmd("<C-l>"), []);
    assert_eq!(gui.lua("return vim.fn.winnr()"), Value::from(2));
    // The panel has the keyboard: from its dock.
    gui.lua("vim.cmd.wincmd('h'); require('neovim_gpui')._visible('files', true)");
    gui.lua("require('neovim_gpui')._focused('files', true)");
    assert_eq!(
        wincmd("<C-l>"),
        [Op::Wincmd {
            dir: "l".into(),
            widget: Some("files".into())
        }]
    );
    assert_eq!(gui.lua("return vim.fn.winnr()"), Value::from(1));
    // Back in the editor: Neovim's again.
    gui.lua("require('neovim_gpui')._focused('files', false)");
    assert_eq!(wincmd("<C-l>"), []);
    assert_eq!(gui.lua("return vim.fn.winnr()"), Value::from(2));
}

/// The bundled plugins load with no install: the GUI points `require` at them.
#[test]
fn the_bundled_plugins_load_without_installing_them() {
    let Some(gui) = start() else { return };
    let loaded = gui.lua(
        "local ok = pcall(require, 'gpui.tasks')
        local ok2, err = pcall(require, 'gpui.nothing_here')
        return { ok, ok2, err:find('no bundled plugin', 1, true) ~= nil }",
    );
    assert_eq!(
        loaded,
        Value::Array(vec![true.into(), false.into(), true.into()])
    );
}

/// The example file tree plugin, driven as the GUI would drive it.
#[test]
fn file_tree_plugin_loads_watches_and_reveals() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("nvim-gpui-tree-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src/deep/er")).unwrap();
    for f in [
        "b.txt",
        "A.txt",
        "src/main.rs",
        "src/deep/er/leaf.rs",
        ".git",
    ] {
        std::fs::write(dir.join(f), "").unwrap();
    }
    let plugin = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    gui.lua(&format!(
        "vim.opt.rtp:append({plugin:?}); vim.cmd.cd({:?}); require('gpui.file_tree').setup({{}})",
        dir.to_str().unwrap()
    ));
    let mut models = Models::default();
    // Apply what the plugin sends, asking it for children as the GUI would,
    // until `until` holds.
    let mut feed = |until: &dyn Fn(&mut Models) -> bool| -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let tree = models.trees.values_mut().next();
            if let Some(tree) = tree {
                let rows: Vec<String> = tree
                    .rows()
                    .iter()
                    .map(|r| {
                        let name = r.key.rsplit('/').next().unwrap();
                        format!("{}{name}", "  ".repeat(r.depth))
                    })
                    .collect();
                if until(&mut models) {
                    return rows;
                }
            }
            assert!(Instant::now() < deadline, "timed out");
            let deadline = Instant::now() + Duration::from_millis(300);
            while Instant::now() < deadline {
                match gui.rx.try_recv() {
                    Ok(n) if n.method == nvim_ui::UI_NOTIFICATION => {
                        let Some(Value::Array(raw)) = n.params.first() else {
                            continue;
                        };
                        for op in raw.iter().filter_map(Op::decode) {
                            if let Op::Model(m) = op {
                                let id = m.model;
                                for key in models.apply(m).load {
                                    gui.call("_load", vec![id.into(), key.into()]);
                                }
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        }
    };
    // Folders first, names in any case, .git hidden.
    let rows = feed(&|m| m.trees.values().any(|t| !t.is_empty()));
    assert_eq!(rows, ["src", "A.txt", "b.txt"]);

    // Opening a file deep down reveals it: each folder on the way loads.
    gui.lua("vim.cmd.edit('src/deep/er/leaf.rs')");
    let rows = feed(&|m| m.trees.values().any(|t| t.reveal.is_some()));
    assert_eq!(
        rows,
        [
            "src",
            "  deep",
            "    er",
            "      leaf.rs",
            "  main.rs",
            "A.txt",
            "b.txt"
        ]
    );

    // Files appearing and going away on disk show up, and the open folders
    // stay open.
    std::fs::write(dir.join("src/deep/new.rs"), "").unwrap();
    std::fs::remove_file(dir.join("b.txt")).unwrap();
    let rows = feed(&|m| {
        let t = m.trees.values_mut().next().unwrap();
        t.rows().len() == 7 && !t.rows().iter().any(|r| r.key.ends_with("b.txt"))
    });
    assert_eq!(
        rows,
        [
            "src",
            "  deep",
            "    er",
            "      leaf.rs",
            "    new.rs",
            "  main.rs",
            "A.txt"
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The example git explorer plugin, on a scratch repository.
#[test]
fn git_explorer_lists_staged_and_unstaged_changes() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping: no git");
        return;
    }
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("nvim-gpui-git-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=T"])
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "1\n").unwrap();
    std::fs::write(dir.join("src/b.rs"), "2\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "first"]);
    std::fs::write(dir.join("a.txt"), "1 changed\n").unwrap();
    std::fs::write(dir.join("src/b.rs"), "2 staged\n").unwrap();
    git(&["add", "src/b.rs"]);
    std::fs::write(dir.join("new.txt"), "new\n").unwrap();

    let plugin = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    gui.lua(&format!(
        "vim.opt.rtp:append({plugin:?}); vim.cmd.cd({:?}); require('gpui.git_explorer').setup({{}})",
        dir.to_str().unwrap()
    ));
    // The panel only asks git while it's showing.
    gui.call("_visible", vec!["git-explorer".into(), true.into()]);

    let mut models = Models::default();
    let texts = |models: &Models| -> Vec<Vec<String>> {
        let mut ids: Vec<_> = models.trees.keys().copied().collect();
        ids.sort();
        ids.iter()
            .map(|id| {
                let t = &models.trees[id];
                t.visible_rows()
                    .iter()
                    .map(|r| {
                        let item = t.item(&r.key).unwrap();
                        format!("{} {}", spans_text(&item.badge), spans_text(&item.text))
                    })
                    .collect()
            })
            .collect()
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        for op in gui.ops_for(200) {
            if let Op::Model(m) = op {
                models.apply(m);
                for t in models.trees.values_mut() {
                    t.rows();
                }
            }
        }
        let t = texts(&models);
        if t.len() >= 2 && !t[1].is_empty() {
            // Staged, then changes (the history has nothing until a file
            // is open).
            assert_eq!(t[0], ["M b.rs"]);
            assert_eq!(t[1], ["M a.txt", "U new.txt"]);
            break;
        }
        assert!(Instant::now() < deadline, "got {t:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The latest tab strips: (window, active buffer name, tab names).
fn tab_state(gui: &Gui) -> Vec<(u64, String, Vec<String>)> {
    let mut last = None;
    for op in gui.ops_for(150) {
        if let Op::Tabs { wins, .. } = op {
            last = Some(wins);
        }
    }
    let wins = last.expect("no tabs op");
    wins.into_iter()
        .map(|w| {
            let active = w
                .tabs
                .iter()
                .find(|t| t.buf == w.active)
                .map_or(String::new(), |t| t.name.clone());
            (w.win, active, w.tabs.into_iter().map(|t| t.name).collect())
        })
        .collect()
}

#[test]
fn buffer_tabs_follow_edits_moves_splits_and_closes() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("nvim-gpui-tabs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("x")).unwrap();
    for f in ["a.txt", "b.txt", "c.txt", "x/a.txt"] {
        std::fs::write(dir.join(f), "text\n").unwrap();
    }
    gui.lua(&format!("vim.cmd.cd({:?})", dir.to_str().unwrap()));
    gui.lua("vim.cmd.edit('a.txt'); vim.cmd.edit('b.txt'); vim.cmd.edit('c.txt')");
    let w1 = gui
        .lua("return vim.api.nvim_get_current_win()")
        .as_u64()
        .unwrap();
    let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // The winbar is left alone: the GUI makes room for the strip itself.
    assert_eq!(gui.lua("return vim.wo.winbar"), Value::from(""));
    let s = tab_state(&gui);
    assert_eq!(
        s,
        [(w1, "c.txt".into(), names(&["a.txt", "b.txt", "c.txt"]))]
    );

    // Opening a file puts it after the active tab.
    gui.lua("vim.cmd.buffer('a.txt'); vim.cmd.edit('x/a.txt')");
    let s = tab_state(&gui);
    // Same names: told apart elsewhere (desc); here only the order matters.
    assert_eq!(s[0].2, names(&["a.txt", "a.txt", "b.txt", "c.txt"]));

    // Reorder by dragging c.txt to the front.
    let buf = |name: &str| gui.lua(&format!("return vim.fn.bufnr('{name}')"));
    gui.call(
        "_tab",
        vec!["move".into(), buf("c.txt"), w1.into(), w1.into(), 1.into()],
    );
    let s = tab_state(&gui);
    assert_eq!(s[0].1, "c.txt");
    assert_eq!(s[0].2, names(&["c.txt", "a.txt", "a.txt", "b.txt"]));

    // Drag b.txt to the right edge: a new split with just b.txt.
    gui.call(
        "_tab",
        vec![
            "split".into(),
            buf("b.txt"),
            w1.into(),
            w1.into(),
            "right".into(),
        ],
    );
    let s = tab_state(&gui);
    assert_eq!(s.len(), 2);
    let w2 = s.iter().find(|w| w.0 != w1).unwrap().0;
    assert_eq!(
        s,
        [
            (w1, "c.txt".into(), names(&["c.txt", "a.txt", "a.txt"])),
            (w2, "b.txt".into(), names(&["b.txt"])),
        ]
    );

    // Move c.txt over to the new split, at the end.
    gui.call(
        "_tab",
        vec!["move".into(), buf("c.txt"), w1.into(), w2.into(), 9.into()],
    );
    let s = tab_state(&gui);
    assert_eq!(s[0].2, names(&["a.txt", "a.txt"]));
    assert_eq!(s[1], (w2, "c.txt".into(), names(&["b.txt", "c.txt"])));

    // Closing the last tabs of a window closes the window.
    gui.call("_tab", vec!["close".into(), buf("b.txt"), w2.into()]);
    gui.call("_tab", vec!["close".into(), buf("c.txt"), w2.into()]);
    let s = tab_state(&gui);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].0, w1);
    // A buffer no tab shows any more is deleted (unlisted).
    assert_eq!(
        gui.lua("return vim.bo[vim.fn.bufnr('c.txt')].buflisted"),
        Value::from(false)
    );

    // :bdelete takes the tab away too.
    gui.lua("vim.cmd('bdelete x/a.txt')");
    let s = tab_state(&gui);
    assert_eq!(s[0].2, names(&["a.txt"]));

    // Closing a modified buffer's tab asks first; cancelling keeps it.
    gui.lua("vim.api.nvim_buf_set_lines(0, 0, -1, false, {'changed'})");
    gui.lua("vim.fn.confirm = function() return 3 end");
    gui.call("_tab", vec!["close".into(), buf("a.txt"), w1.into()]);
    gui.lua("vim.wait(20)");
    assert_eq!(tab_state(&gui)[0].2, names(&["a.txt"]));
    gui.lua("vim.fn.confirm = function() return 2 end");
    gui.call("_tab", vec!["close".into(), buf("a.txt"), w1.into()]);
    gui.lua("vim.wait(20)");
    // The last tab of the last window leaves an empty window, with no tab.
    let s = tab_state(&gui);
    assert_eq!(s, [(w1, String::new(), Vec::<String>::new())]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Closing the last file tab of the editor split keeps the split, showing
/// an empty buffer, when a side panel or the quickfix list is open beside
/// it (#365); with two editor splits, the emptied one still closes.
#[test]
fn the_last_editor_split_stays_beside_a_sidebar_or_quickfix() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("nvim-gpui-last-split-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["a.txt", "b.txt"] {
        std::fs::write(dir.join(f), "text\n").unwrap();
    }
    gui.lua(&format!("vim.cmd.cd({:?})", dir.to_str().unwrap()));
    gui.lua(
        "_G.tabs = require('neovim_gpui.tabs')
         _G.close_all = function(win)
           for _, b in ipairs(tabs.list(win)) do tabs.close(b, win) end
         end
         -- Whether `win` is open, whether it shows the empty buffer, and
         -- how many windows the tab page has.
         _G.state = function(win)
           local valid = vim.api.nvim_win_is_valid(win)
           return {
             valid,
             valid and vim.b[vim.api.nvim_win_get_buf(win)].neovim_gpui_placeholder == true,
             #vim.api.nvim_tabpage_list_wins(0),
           }
         end",
    );
    let state = |win: &Value| gui.call_lua("return state(...)", vec![win.clone()]);
    let kept = Value::Array(vec![true.into(), true.into(), 2.into()]);

    // An nvim-tree-like panel on the left.
    gui.lua("vim.cmd.edit('a.txt')");
    let w1 = gui.lua("return vim.api.nvim_get_current_win()");
    gui.lua(
        "vim.cmd('topleft vnew')
         vim.bo.buftype = 'nofile'
         vim.bo.filetype = 'NvimTree'
         vim.cmd('wincmd p')",
    );
    gui.call_lua("close_all(...)", vec![w1.clone()]);
    assert_eq!(state(&w1), kept, "beside a sidebar");
    gui.lua("vim.cmd('only')");

    // The quickfix list below.
    gui.lua("vim.cmd.edit('a.txt'); vim.cmd('copen'); vim.cmd('wincmd p')");
    gui.call_lua("close_all(...)", vec![w1.clone()]);
    assert_eq!(state(&w1), kept, "above the quickfix list");

    // Two editor splits beside the quickfix list: the emptied one closes.
    gui.lua("vim.cmd.edit('a.txt'); vim.cmd('vsplit b.txt')");
    let w2 = gui.lua("return vim.api.nvim_get_current_win()");
    gui.call_lua("close_all(...)", vec![w2.clone()]);
    let s = state(&w2);
    assert_eq!(
        s,
        Value::Array(vec![false.into(), false.into(), 2.into()]),
        "one of two editor splits"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// With `tabs_close = "hide"`, closing a modified tab hides it without
/// asking, and the buffer keeps its changes; deleting still asks (#366).
#[test]
fn hiding_a_modified_tab_asks_nothing() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("nvim-gpui-hide-modified-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(f), "text\n").unwrap();
    }
    gui.lua(&format!("vim.cmd.cd({:?})", dir.to_str().unwrap()));
    gui.lua(
        "_G.asked = 0
         vim.fn.confirm = function() asked = asked + 1 return 3 end
         vim.g.neovim_gpui = { tabs_close = 'hide' }
         vim.cmd.edit('a.txt'); vim.cmd.edit('b.txt')
         vim.api.nvim_buf_set_lines(0, 0, -1, false, {'changed'})",
    );
    let win = gui.lua("return vim.api.nvim_get_current_win()");
    let buf = |name: &str| gui.lua(&format!("return vim.fn.bufnr('{name}')"));
    let b = buf("b.txt");
    gui.call("_tab", vec!["close".into(), b.clone(), win.clone()]);
    gui.lua("vim.wait(50)");
    assert_eq!(gui.lua("return asked"), Value::from(0));
    assert_eq!(tab_names(&gui), ["a.txt"]);
    assert_eq!(
        gui.call_lua(
            "local b = ... return { vim.api.nvim_buf_is_loaded(b), vim.bo[b].modified }",
            vec![b]
        ),
        Value::Array(vec![true.into(), true.into()])
    );

    // The default deletes the buffer, so it asks (Cancel keeps the tab).
    gui.lua(
        "vim.g.neovim_gpui = {}
         vim.cmd.edit('c.txt')
         vim.api.nvim_buf_set_lines(0, 0, -1, false, {'changed'})",
    );
    gui.call("_tab", vec!["close".into(), buf("c.txt"), win]);
    gui.lua("vim.wait(50)");
    assert_eq!(gui.lua("return asked"), Value::from(1));
    assert_eq!(tab_names(&gui), ["a.txt", "c.txt"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Tab names in the current window's strip.
fn tab_names(gui: &Gui) -> Vec<String> {
    let win = gui.lua("return vim.api.nvim_get_current_win()").as_u64();
    tab_state(gui)
        .into_iter()
        .find(|w| Some(w.0) == win)
        .map(|w| w.2)
        .unwrap_or_default()
}

/// `neovim-gpui .` with netrw: one tab for the listing, none left behind
/// by the directory it replaced or by the listing once a file takes its
/// place, and browsing again doesn't pile up directory tabs (#179).
#[test]
fn netrw_leaves_no_directory_or_listing_tabs() {
    let dir = temp_dir().join(format!("nvim-gpui-netrw-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("a.txt"), "text\n").unwrap();
    std::fs::write(dir.join("src/b.txt"), "text\n").unwrap();
    let Some(gui) = start_in(&dir, &["."]) else {
        return;
    };
    gui.lua("vim.wait(1000, function() return vim.bo.filetype == 'netrw' end)");
    assert_eq!(gui.lua("return vim.bo.filetype"), Value::from("netrw"));
    assert_eq!(tab_names(&gui).len(), 1, "{:?}", tab_names(&gui));

    // Open a file from the listing: only its tab is left.
    gui.lua("vim.cmd.edit('a.txt')");
    assert_eq!(tab_names(&gui), ["a.txt"]);

    // Browse again, twice, then open another file.
    for _ in 0..2 {
        gui.lua("vim.cmd.Explore()");
        gui.lua("vim.wait(1000, function() return vim.bo.filetype == 'netrw' end)");
        assert_eq!(tab_names(&gui).len(), 2, "{:?}", tab_names(&gui));
        gui.lua("vim.cmd.buffer('a.txt')");
    }
    gui.lua("vim.cmd.edit('src/b.txt')");
    assert_eq!(tab_names(&gui), ["a.txt", "b.txt"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An explorer that names an unlisted buffer after the folder it shows and
/// wipes it once hidden, as oil.nvim does: the listing has a tab while it's
/// shown, and :edit of a directory keeps its tab while shown.
#[test]
fn an_explorers_unlisted_listing_has_a_tab_only_while_shown() {
    let dir = temp_dir().join(format!("nvim-gpui-explorer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("a.txt"), "text\n").unwrap();
    let Some(gui) = start_in(&dir, &["a.txt"]) else {
        return;
    };
    // No netrw: a directory stays a plain buffer.
    gui.lua("vim.api.nvim_clear_autocmds({ group = 'FileExplorer' })");
    gui.lua(
        "local b = vim.api.nvim_create_buf(false, true)
         vim.api.nvim_buf_set_name(b, 'explorer://' .. vim.fn.getcwd() .. '/')
         vim.api.nvim_buf_set_lines(b, 0, -1, false, { 'src/', 'a.txt' })
         vim.bo[b].bufhidden = 'wipe'
         vim.api.nvim_win_set_buf(0, b)",
    );
    assert_eq!(tab_names(&gui).len(), 2, "{:?}", tab_names(&gui));
    gui.lua("vim.cmd.buffer('a.txt')");
    assert_eq!(tab_names(&gui), ["a.txt"]);

    // Unlisted but not wiped: still no tab once hidden.
    gui.lua(
        "local b = vim.api.nvim_create_buf(false, true)
         vim.api.nvim_buf_set_name(b, 'explorer://' .. vim.fn.getcwd() .. '/src/')
         vim.api.nvim_buf_set_lines(b, 0, -1, false, { 'x' })
         vim.api.nvim_win_set_buf(0, b)",
    );
    assert_eq!(tab_names(&gui).len(), 2, "{:?}", tab_names(&gui));
    gui.lua("vim.cmd.buffer('a.txt')");
    assert_eq!(tab_names(&gui), ["a.txt"]);

    // :edit of a directory with no explorer: its tab stays while shown,
    // and goes once a file replaces it.
    gui.lua("vim.cmd.edit('src')");
    assert_eq!(tab_names(&gui).len(), 2, "{:?}", tab_names(&gui));
    gui.lua("vim.cmd.buffer('a.txt')");
    assert_eq!(tab_names(&gui), ["a.txt"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A help page (unlisted) has its tab while a split shows it, and loses it
/// once hidden; listed buffers keep theirs.
#[test]
fn a_help_page_has_a_tab_only_while_shown() {
    let Some(gui) = start() else { return };
    gui.lua("vim.cmd.help('help.txt')");
    let help = gui.lua("return vim.api.nvim_get_current_win()").as_u64();
    assert_eq!(tab_names(&gui), ["help (help)"]);
    // Something else in the help window: the help page is hidden.
    gui.lua("vim.cmd.enew()");
    let s = tab_state(&gui);
    let w = s.iter().find(|w| Some(w.0) == help).unwrap();
    assert!(!w.2.contains(&"help (help)".to_string()), "{s:?}");
    // Shown again, then its window closed: gone everywhere.
    gui.lua("vim.cmd.help('help.txt')");
    assert!(tab_names(&gui).contains(&"help (help)".to_string()));
    gui.lua("vim.cmd.close()");
    let s = tab_state(&gui);
    assert!(
        s.iter().all(|w| !w.2.contains(&"help (help)".to_string())),
        "{s:?}"
    );
}

/// Every split's tabs, by tab page: (shown, tabs) file names.
fn all_tabs(gui: &Gui) -> Vec<Vec<(String, Vec<String>)>> {
    let v = gui.lua(
        "local tabs = require('neovim_gpui.tabs')
         local name = function(b) return vim.fn.fnamemodify(vim.api.nvim_buf_get_name(b), ':t') end
         local out = {}
         for _, tp in ipairs(vim.api.nvim_list_tabpages()) do
           local page = {}
           for _, w in ipairs(vim.api.nvim_tabpage_list_wins(tp)) do
             page[#page + 1] = { name(vim.api.nvim_win_get_buf(w)), vim.tbl_map(name, tabs.list(w)) }
           end
           out[#out + 1] = page
         end
         return vim.json.encode(out)",
    );
    serde_json::from_str(v.as_str().unwrap()).unwrap()
}

fn page(wins: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    wins.iter()
        .map(|(shown, tabs)| {
            (
                shown.to_string(),
                tabs.iter().map(|s| s.to_string()).collect(),
            )
        })
        .collect()
}

/// `neovim-gpui a.txt b.txt` opens a tab for each file (#185).
#[test]
fn argv_files_each_get_a_tab() {
    let dir = temp_dir().join(format!("nvim-gpui-argv-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(f), "text\n").unwrap();
    }
    let Some(gui) = start_in(&dir, &["a.txt", "b.txt", "c.txt"]) else {
        return;
    };
    gui.lua("vim.wait(50)");
    assert_eq!(
        all_tabs(&gui),
        [page(&[("a.txt", &["a.txt", "b.txt", "c.txt"])])]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Each split's buffer tabs come back with `:mksession` and `-S`, and the
/// session's arglist doesn't add a tab to whichever split is current
/// (#185). The file still loads in plain nvim, and `<session>x.vim` is
/// left to the user.
#[test]
fn buffer_tabs_survive_a_session() {
    let dir = temp_dir().join(format!("nvim-gpui-session-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "main.rs"] {
        std::fs::write(dir.join(f), "text\n").unwrap();
    }
    let extra = "let g:user_extra = 1\n";
    std::fs::write(dir.join("sx.vim"), extra).unwrap();
    let session = dir.join("s.vim");
    let left = ["a.txt", "b.txt", "c.txt"];
    let right = ["main.rs", "d.txt", "a.txt"];
    {
        let Some(gui) = start_in(&dir, &["main.rs"]) else {
            return;
        };
        gui.lua(
            "vim.cmd.edit('a.txt'); vim.cmd.edit('b.txt'); vim.cmd.edit('c.txt')
             vim.cmd('bdelete main.rs')
             vim.cmd('botright vsplit main.rs'); vim.cmd.edit('d.txt'); vim.cmd.edit('a.txt')
             vim.cmd.buffer('d.txt')
             vim.cmd.tabnew('e.txt')
             vim.cmd('1tabnext | 1wincmd w')",
        );
        let before = all_tabs(&gui);
        assert_eq!(
            before,
            [
                page(&[("c.txt", &left), ("d.txt", &right)]),
                page(&[("e.txt", &["e.txt"])]),
            ]
        );
        gui.lua(&format!(
            "vim.cmd.mksession({{ {:?}, bang = true }})",
            session.to_str().unwrap()
        ));
    }
    assert_eq!(std::fs::read_to_string(dir.join("sx.vim")).unwrap(), extra);
    // b.txt is a folder now: no tab for it, as #179 drops a hidden
    // directory's tab.
    std::fs::remove_file(dir.join("b.txt")).unwrap();
    std::fs::create_dir(dir.join("b.txt")).unwrap();

    let Some(gui) = start_in(&dir, &["-S", "s.vim"]) else {
        return;
    };
    gui.lua("vim.wait(50)");
    assert_eq!(
        all_tabs(&gui),
        [
            page(&[("c.txt", &["a.txt", "c.txt"]), ("d.txt", &right)]),
            page(&[("e.txt", &["e.txt"])]),
        ]
    );
    assert_eq!(gui.lua("return vim.g.user_extra"), Value::from(1));
    drop(gui);

    // In plain nvim the block does nothing, and nothing fails.
    let out = std::process::Command::new("nvim")
        .args([
            "--headless",
            "--clean",
            "-n",
            "-S",
            "s.vim",
            "-c",
            "call writefile([v:errmsg, string(get(w:, 'neovim_gpui_tabs', 'none')), g:user_extra], 'out')",
            "-c",
            "qa!",
        ])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        std::fs::read_to_string(dir.join("out")).unwrap(),
        "\n'none'\n1\n"
    );

    // A session without the lists: each split keeps the buffer it shows,
    // and the arglist's main.rs lands in none of them.
    let text = std::fs::read_to_string(&session).unwrap();
    let cut = text.find("\" neovim-gpui:").unwrap();
    std::fs::write(&session, &text[..cut]).unwrap();
    let Some(gui) = start_in(&dir, &["-S", "s.vim"]) else {
        return;
    };
    gui.lua("vim.wait(50)");
    assert_eq!(
        all_tabs(&gui),
        [
            page(&[("c.txt", &["c.txt"]), ("d.txt", &["d.txt"])]),
            page(&[("e.txt", &["e.txt"])]),
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Closing a terminal's tab asks first while something runs in it (#84):
/// not for a shell at its prompt, nor once its job has exited.
#[cfg(unix)]
#[test]
fn closing_a_busy_terminal_tab_asks_first() {
    let Some(gui) = start() else { return };
    gui.lua(
        "vim.o.shell = 'sh'
         _G.asked = {}
         _G.answer = 2
         vim.fn.confirm = function(msg) table.insert(asked, msg) return answer end",
    );
    let win = gui.lua("return vim.api.nvim_get_current_win()");
    let open = |cmd: &str| {
        gui.lua(&format!(
            "vim.cmd({cmd:?}) return vim.api.nvim_get_current_buf()"
        ))
    };
    let close = |buf: &Value| {
        gui.call("_tab", vec!["close".into(), buf.clone(), win.clone()]);
        gui.lua("vim.wait(50)");
    };
    let valid = |buf: &Value| {
        gui.call_lua("return vim.api.nvim_buf_is_valid(...)", vec![buf.clone()])
            == Value::from(true)
    };
    let asked = || gui.lua("return asked");
    // Send a line to a terminal's shell, and wait until `cond` holds.
    let run = |buf: &Value, line: &str, cond: &str| {
        gui.call_lua(
            &format!(
                "local buf = ...
                 local process = require('neovim_gpui.process')
                 local pid = vim.b[buf].terminal_job_pid
                 vim.api.nvim_chan_send(vim.bo[buf].channel, {line:?})
                 return vim.wait(5000, function() return {cond} end, 20)"
            ),
            vec![buf.clone()],
        )
    };

    // A shell at its prompt closes without a word.
    let idle = open("terminal");
    gui.lua("vim.wait(300)");
    close(&idle);
    assert!(!valid(&idle), "idle shell closed");
    assert_eq!(asked(), Value::Array(vec![]));

    // A background job at the prompt (`cmd &`, a prompt's gitstatusd)
    // isn't running in it: what counts is the terminal's foreground
    // process group.
    let bg = open("terminal");
    run(
        &bg,
        "sleep 30 &\n",
        "#vim.api.nvim_get_proc_children(pid) > 0",
    );
    close(&bg);
    assert!(!valid(&bg), "shell with a background job closed");
    assert_eq!(asked(), Value::Array(vec![]));

    // A shell running a program asks, naming it; Cancel keeps it running.
    let busy = open("terminal");
    run(&busy, "sleep 30\n", "process.terminal_busy(buf) ~= nil");
    close(&busy);
    assert_eq!(asked(), Value::Array(vec!["Stop sleep?".into()]));
    assert!(valid(&busy), "Cancel keeps the terminal");
    assert_eq!(
        gui.call_lua(
            "return vim.fn.jobwait({ vim.bo[...].channel }, 0)[1]",
            vec![busy.clone()]
        ),
        Value::from(-1),
        "and its job"
    );
    // Stop closes it, and the job with it.
    let chan = gui.call_lua("return vim.bo[...].channel", vec![busy.clone()]);
    gui.lua("answer = 1");
    close(&busy);
    assert!(!valid(&busy), "Stop closes the terminal");
    assert_ne!(
        gui.call_lua("return vim.fn.jobwait({ ... }, 2000)[1]", vec![chan]),
        Value::from(-1),
        "and stops its job"
    );

    // toggleterm starts `shell;#toggleterm#1`: the marker isn't a program,
    // and the shell it starts is looked into.
    gui.lua("asked = {} answer = 2");
    let tt = gui.lua(
        "vim.cmd.enew()
         vim.fn.jobstart('sh;#toggleterm#1', { term = true })
         return vim.api.nvim_get_current_buf()",
    );
    gui.lua("vim.wait(300)");
    assert_eq!(
        gui.call_lua(
            "return require('neovim_gpui.process').terminal_busy(...)",
            vec![tt.clone()]
        ),
        Value::Nil,
        "idle toggleterm"
    );
    run(&tt, "sleep 30\n", "process.terminal_busy(buf) ~= nil");
    close(&tt);
    assert_eq!(asked(), Value::Array(vec!["Stop sleep?".into()]));
    gui.lua("answer = 1");
    close(&tt);
    assert!(!valid(&tt), "Stop closes toggleterm's terminal");
    // Idle, it closes without asking.
    gui.lua("asked = {}");
    let tt = gui.lua(
        "vim.cmd.enew()
         vim.fn.jobstart('sh;#toggleterm#1', { term = true })
         return vim.api.nvim_get_current_buf()",
    );
    gui.lua("vim.wait(300)");
    close(&tt);
    assert!(!valid(&tt), "idle toggleterm closed");
    assert_eq!(asked(), Value::Array(vec![]));

    // A program that isn't a shell asks until it exits, then doesn't.
    gui.lua("asked = {} answer = 2");
    let prog = open("terminal sleep 30");
    // Once sh runs it (exec'd, or as its child).
    gui.lua(
        "local buf = vim.api.nvim_get_current_buf()
         vim.wait(2000, function()
           return require('neovim_gpui.process').terminal_busy(buf) ~= nil
         end, 10)",
    );
    close(&prog);
    assert_eq!(asked(), Value::Array(vec!["Stop sleep?".into()]));
    assert!(valid(&prog));
    gui.call_lua("vim.fn.jobstop(vim.bo[...].channel)", vec![prog.clone()]);
    gui.call_lua(
        "vim.fn.jobwait({ vim.bo[...].channel }, 2000)",
        vec![prog.clone()],
    );
    close(&prog);
    assert!(!valid(&prog), "an exited job closes");
    assert_eq!(asked(), Value::Array(vec!["Stop sleep?".into()]));
}

/// What a buffer tab's right-click menu runs.
#[test]
fn the_tab_menu_closes_splits_and_copies() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("nvim-gpui-tabmenu-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        std::fs::write(dir.join(f), "text\n").unwrap();
    }
    gui.lua(&format!("vim.cmd.cd({:?})", dir.to_str().unwrap()));
    gui.lua("for _, f in ipairs({'a', 'b', 'c', 'd'}) do vim.cmd.edit(f .. '.txt') end");
    let w1 = gui
        .lua("return vim.api.nvim_get_current_win()")
        .as_u64()
        .unwrap();
    let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let buf = |name: &str| gui.lua(&format!("return vim.fn.bufnr('{name}')"));
    let tab = |action: &str, name: &str| {
        gui.call("_tab", vec![action.into(), buf(name), w1.into()]);
    };

    // Copy path, absolute and relative.
    tab("copy_path", "b.txt");
    let path = dir.join("b.txt");
    assert_eq!(
        gui.lua("return vim.fn.getreg('\"')"),
        Value::from(path.to_str().unwrap())
    );
    tab("copy_relative_path", "b.txt");
    assert_eq!(gui.lua("return vim.fn.getreg('\"')"), Value::from("b.txt"));

    // Close to the right of b.txt; c.txt has changes, so it asks and stays.
    gui.lua("vim.fn.confirm = function() return 3 end");
    gui.lua("vim.api.nvim_buf_set_lines(vim.fn.bufnr('c.txt'), 0, -1, false, {'changed'})");
    tab("close_right", "b.txt");
    gui.lua("vim.wait(20)");
    assert_eq!(tab_state(&gui)[0].2, names(&["a.txt", "b.txt", "c.txt"]));

    // Close saved: only the one with changes is left.
    tab("close_saved", "c.txt");
    gui.lua("vim.wait(20)");
    assert_eq!(tab_state(&gui)[0].2, names(&["c.txt"]));

    // Split right keeps the tab where it was, and shows it beside too.
    tab("split_right", "c.txt");
    let s = tab_state(&gui);
    assert_eq!(s.len(), 2);
    assert!(s.iter().all(|w| w.2 == names(&["c.txt"])), "{s:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// How `g:neovim_gpui` turns the ext options off: the one rule the app, the
/// startup wait and `:checkhealth` share.
#[test]
fn the_ext_options_resolve_in_one_place() {
    let Some(gui) = start() else { return };
    let plan = |config: &str| {
        let got = gui.lua(&format!(
            "local p = require('neovim_gpui')._ext_plan({config}) \
             return table.concat(p.off, ',') .. '|' .. (p.warning and 'warn' or '')"
        ));
        got.as_str().unwrap().to_string()
    };
    assert_eq!(plan("{}"), "|");
    assert_eq!(plan("{ native_ui = true }"), "|");
    assert_eq!(
        plan("{ native_ui = false }"),
        "ext_cmdline,ext_popupmenu,ext_messages|"
    );
    assert_eq!(
        plan("{ ext_cmdline = false, ext_popupmenu = false, ext_messages = false }"),
        "ext_cmdline,ext_popupmenu,ext_messages|"
    );
    // An explicit ext_* wins over native_ui, and native_ui leaves the
    // tabline alone.
    assert_eq!(
        plan("{ native_ui = false, ext_popupmenu = true }"),
        "ext_cmdline,ext_messages|"
    );
    assert_eq!(
        plan("{ native_ui = true, ext_tabline = false }"),
        "ext_tabline|"
    );
    // Neovim's ext_messages implies ext_cmdline, however it was asked for.
    assert_eq!(plan("{ ext_cmdline = false }"), "|warn");
    assert_eq!(
        plan("{ native_ui = false, ext_messages = true }"),
        "ext_popupmenu|warn"
    );
}

/// `:help neovim-gpui` and `:checkhealth neovim_gpui` work in the app.
#[test]
fn help_and_health_are_on_the_runtimepath() {
    let Some(gui) = start() else { return };
    let deadline = Instant::now() + Duration::from_secs(5);
    while gui.lua("return #vim.api.nvim_get_runtime_file('doc/neovim-gpui.txt', false)")
        != Value::from(1)
    {
        assert!(Instant::now() < deadline, "the help isn't on 'runtimepath'");
        std::thread::sleep(Duration::from_millis(20));
    }
    gui.lua("vim.cmd('help neovim-gpui-options')");
    assert_eq!(
        gui.lua("return vim.fn.expand('%:t')"),
        Value::from("neovim-gpui.txt")
    );
    gui.lua("vim.cmd('helpclose') vim.g.neovim_gpui = { densty = 'compact' }");
    gui.lua("vim.cmd('checkhealth neovim_gpui')");
    let text = gui.lua("return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\\n')");
    let text = text.as_str().unwrap();
    // No layout is the supported default, so it's OK, not a warning.
    let no_layout = text
        .lines()
        .find(|l| l.contains("No layout: "))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(
        no_layout.contains("OK No layout: the built-in default (Neovim's tab pages in the title bar). To add panels, see :help |neovim-gpui-layout|"),
        "{no_layout}"
    );
    assert!(
        text.contains("g:neovim_gpui.densty: unknown option (did you mean density?)"),
        "{text}"
    );
    assert!(!text.contains("Not running inside"), "{text}");
    // Started by the test, not through `SpawnConfig::resolve`.
    assert!(text.contains("Not known: the app didn't start"), "{text}");

    // Which environment Neovim got, and why.
    gui.lua(
        "vim.cmd('bwipeout') require('neovim_gpui')._environment = { source = 'merged', \
         shell = '/bin/zsh', ms = 120, added = { 'CARGO_HOME' }, path_added = { '/opt/x/bin' } }",
    );
    gui.lua("vim.cmd('checkhealth neovim_gpui')");
    let text = gui.lua("return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\\n')");
    let text = text.as_str().unwrap();
    assert!(
        text.contains("plus what it lacked from your login shell (/bin/zsh, 120 ms)"),
        "{text}"
    );
    assert!(
        text.contains("Variables from the login shell: CARGO_HOME"),
        "{text}"
    );
    assert!(
        text.contains("PATH entries from the login shell: /opt/x/bin"),
        "{text}"
    );
    gui.lua(
        "vim.cmd('bwipeout') require('neovim_gpui')._environment = \
         { source = 'shell_failed', shell = '/bin/zsh', reason = 'timed out after 5 s' }",
    );
    gui.lua("vim.cmd('checkhealth neovim_gpui')");
    let text = gui.lua("return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\\n')");
    let text = text.as_str().unwrap();
    assert!(
        text.contains("your login shell (/bin/zsh) didn't answer: it timed out after 5 s."),
        "{text}"
    );
    assert!(text.contains("NVIM_GPUI_NO_LOGIN_SHELL=1"), "{text}");
    // PATH, one entry per line, in order.
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let at = lines
        .iter()
        .position(|l| l.ends_with("PATH, in the order Neovim searches it:"))
        .expect(text);
    let path = gui.lua("return vim.env.PATH");
    let path: Vec<&str> = path.as_str().unwrap().split(':').collect();
    assert_eq!(lines[at + 1..at + 1 + path.len()], path[..], "{text}");
    gui.lua("require('neovim_gpui')._environment = nil");

    // noice.nvim needs all three ext options off, and ext_cmdline alone
    // can't be.
    gui.lua(
        "vim.cmd('bwipeout') package.loaded.noice = {} \
         vim.g.neovim_gpui = { ext_cmdline = false }",
    );
    gui.lua("vim.cmd('checkhealth neovim_gpui')");
    let text = gui.lua("return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\\n')");
    let text = text.as_str().unwrap();
    assert!(
        text.contains("can't be turned off while ext_messages is on"),
        "{text}"
    );
    assert!(
        text.contains("still draws ext_cmdline, ext_popupmenu, ext_messages"),
        "{text}"
    );
    assert!(text.contains("Set native_ui = false"), "{text}");

    // native_ui = false turns off all three; an explicit ext_* wins over it.
    gui.lua("vim.cmd('bwipeout') vim.g.neovim_gpui = { native_ui = false }");
    gui.lua("vim.cmd('checkhealth neovim_gpui')");
    let text = gui.lua("return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\\n')");
    let text = text.as_str().unwrap();
    assert!(!text.contains("still draws"), "{text}");
    assert!(!text.contains("unknown option"), "{text}");
    gui.lua(
        "vim.cmd('bwipeout') \
         vim.g.neovim_gpui = { native_ui = false, ext_popupmenu = true }",
    );
    gui.lua("vim.cmd('checkhealth neovim_gpui')");
    let text = gui.lua("return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\\n')");
    let text = text.as_str().unwrap();
    assert!(text.contains("still draws ext_popupmenu."), "{text}");
    assert!(text.contains("Take out ext_popupmenu = true"), "{text}");
}

/// `:checkhealth neovim_gpui` repeats the "font not installed" warning,
/// from what the app sends when it resolves 'guifont'
/// ([`Neovim::set_font_report`]).
#[test]
fn health_reports_fonts_that_are_not_installed() {
    let Some(gui) = start() else { return };
    let checkhealth = || {
        gui.lua(
            "pcall(vim.cmd, 'bwipeout') vim.cmd('checkhealth neovim_gpui') \
             return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\\n')",
        )
        .as_str()
        .unwrap()
        .to_string()
    };
    let health = |guifont: &str, resolved: &[&str], missing: &[&str], default: bool| {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        let report = nvim_ui::FontReport {
            guifont: guifont.into(),
            resolved: names(resolved),
            missing: names(missing),
            using: "DejaVu Sans Mono".into(),
            default,
        };
        gui.nvim.set_font_report(&report).unwrap();
        checkhealth()
    };
    let text = checkhealth();
    assert!(text.contains("Font ~"), "{text}");
    assert!(text.contains("Not known yet"), "{text}");

    // A family that isn't installed: named, with the font used instead.
    let text = health("JetBrains Mono:h14", &[], &["JetBrains Mono"], false);
    assert!(
        text.contains("'guifont' is \"JetBrains Mono:h14\""),
        "{text}"
    );
    assert!(
        text.contains("WARNING Not installed: JetBrains Mono. Using DejaVu Sans Mono instead."),
        "{text}"
    );
    assert!(text.contains("List fallbacks after a comma"), "{text}");

    // Their own list falls back to an installed family: no advice to.
    let text = health(
        "JetBrains Mono,DejaVu Sans Mono:h14",
        &["DejaVu Sans Mono"],
        &["JetBrains Mono"],
        false,
    );
    assert!(
        text.contains("WARNING Not installed: JetBrains Mono."),
        "{text}"
    );
    assert!(!text.contains("List fallbacks"), "{text}");

    // Every family installed.
    let text = health("DejaVu Sans Mono:h12", &["DejaVu Sans Mono"], &[], false);
    assert!(text.contains("OK Installed: DejaVu Sans Mono"), "{text}");
    assert!(!text.contains("Not installed"), "{text}");

    // Neovim's own default names fonts most machines lack: no warning.
    let text = health(
        "Source Code Pro,DejaVu Sans Mono,Courier New,monospace",
        &["DejaVu Sans Mono"],
        &["Source Code Pro"],
        true,
    );
    assert!(!text.contains("Not installed"), "{text}");
    assert!(text.contains("OK Neovim's default 'guifont'"), "{text}");
}

/// The config hook keeps the default shortcuts it added and those it
/// skipped because the key was taken, and `:checkhealth neovim_gpui` names
/// each key that isn't the app's, whether it was taken before the hook ran
/// or mapped over afterwards, with what's there now and what to map
/// instead. Running the hook again (`:connect`) starts the lists over.
#[test]
fn health_reports_shortcuts_skipped_or_mapped_over() {
    let Some(gui) = start() else { return };
    let checkhealth = || {
        gui.lua(
            "pcall(vim.cmd, 'bwipeout') vim.cmd('checkhealth neovim_gpui') \
             return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\\n')",
        )
        .as_str()
        .unwrap()
        .to_string()
    };
    let records = |list: &str| {
        let got = gui.lua(&format!(
            "return vim.tbl_map(function(s) return table.concat({{ s.mode, s.lhs, s.desc, s.how or '' }}, '|') \
             end, require('neovim_gpui')._{list}_mappings)"
        ));
        got.as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let keys = gui.lua(
        "local keys = {} for _, s in ipairs(require('neovim_gpui')._added_mappings) do \
         keys[s.lhs] = true end return vim.tbl_count(keys)",
    );
    let keys = keys.as_u64().unwrap();
    assert!(keys > 10, "{keys}");
    assert!(records("skipped").is_empty());
    let added = records("added");
    assert!(
        added.contains(
            &"n|<C-w>l|window l, or the dock that way|require(\"neovim_gpui\").wincmd(\"l\")"
                .into()
        ),
        "{added:?}"
    );
    let text = checkhealth();
    assert!(text.contains("Shortcuts ~"), "{text}");
    assert!(
        text.contains(&format!("OK {keys} of the app's shortcuts are mapped")),
        "{text}"
    );
    assert!(!text.contains("isn't the app's"), "{text}");

    // Someone else's <C-w>l in Normal and Visual mode, then the hook again,
    // twice.
    gui.lua(
        "vim.keymap.set('n', '<C-w>l', '<Cmd>echo 1<CR>', { desc = 'my right' }) \
         vim.keymap.set('x', '<C-w>l', '<Cmd>echo 2<CR>')",
    );
    let info = block_on(gui.nvim.get_api_info()).unwrap();
    for _ in 0..2 {
        gui.lua("require('neovim_gpui')._skipped_mappings = nil");
        block_on(gui.nvim.install_config_hook(info.channel_id)).expect("hook");
        let deadline = Instant::now() + Duration::from_secs(5);
        while gui.lua("return require('neovim_gpui')._skipped_mappings ~= nil") != Value::from(true)
        {
            assert!(Instant::now() < deadline, "the hook didn't run again");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert_eq!(
        records("skipped"),
        [
            "n|<C-w>l|window l, or the dock that way|require(\"neovim_gpui\").wincmd(\"l\")",
            "x|<C-w>l|window l, or the dock that way|require(\"neovim_gpui\").wincmd(\"l\")",
        ]
    );
    assert_eq!(
        records("added").len(),
        added.len() - 2,
        "not doubled by the runs"
    );
    let text = checkhealth();
    assert!(
        text.contains(&format!(
            "OK {} of the app's shortcuts are mapped",
            keys - 1
        )),
        "{text}"
    );
    assert!(
        text.contains(
            "WARNING <C-w>l in n mode isn't the app's \"window l, or the dock that way\": \
             the key is already mapped to \"my right\" (<Cmd>echo 1<CR>)."
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "WARNING <C-w>l in x mode isn't the app's \"window l, or the dock that way\": \
             the key is already mapped to <Cmd>echo 2<CR>."
        ),
        "{text}"
    );
    assert!(
        text.contains("map another key to require(\"neovim_gpui\").wincmd(\"l\")."),
        "{text}"
    );

    // A plugin loaded later (vim-tmux-navigator, say) maps <C-w>h over
    // ours, from a script: health says so, and where.
    let script = temp_dir().join(format!("gpui-later-{}.vim", std::process::id()));
    std::fs::write(&script, "nnoremap <C-w>h <Cmd>echo 3<CR>\n").unwrap();
    gui.call_lua("vim.cmd.source(...)", vec![script.to_str().unwrap().into()]);
    let text = checkhealth();
    assert!(
        text.contains(&format!(
            "OK {} of the app's shortcuts are mapped",
            keys - 1
        )),
        "<C-w>h is still ours in Visual mode: {text}"
    );
    let script_name = gui.call_lua(
        "local m = vim.fn.maparg('<C-w>h', 'n', false, true) \
         return vim.fn.getscriptinfo({ sid = m.sid })[1].name",
        vec![],
    );
    assert!(
        text.contains(
            "WARNING <C-w>h in n mode isn't the app's \"window h, or the dock that way\" any more: \
             it was mapped again after the app added it, to <Cmd>echo 3<CR>."
        ),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "Remove that mapping (set in {}:1), or map another key to require(\"neovim_gpui\").wincmd(\"h\").",
            script_name.as_str().unwrap()
        )),
        "{text}"
    );
    let _ = std::fs::remove_file(&script);

    // With default_mappings = false, none are added, and health says so.
    gui.lua("vim.g.neovim_gpui = { default_mappings = false }");
    let text = checkhealth();
    assert!(
        text.contains("default_mappings = false: the app adds none of its shortcuts"),
        "{text}"
    );
    assert!(!text.contains("isn't the app's"), "{text}");
}

/// A tab with unsaved changes moves to another Neovim (another window of
/// the app) with its text and undo history.
#[test]
fn a_modified_buffer_moves_between_neovims_with_its_undo_history() {
    let (Some(a), Some(b)) = (start(), start()) else {
        return;
    };
    let dir = temp_dir().join(format!("nvim-gpui-move-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("f.txt");
    std::fs::write(&file, "one\n").unwrap();
    let path = file.to_str().unwrap();
    a.lua(&format!("vim.cmd.edit({path:?})"));
    // Two separate changes, so two undo steps.
    a.lua("vim.cmd('normal! otwo'); vim.cmd('let &undolevels = &undolevels'); vim.cmd('normal! othree')");
    let buf = a.lua("return vim.api.nvim_get_current_buf()");
    let data = a.lua(&format!(
        "return require('neovim_gpui.tabs')._export({buf})"
    ));
    a.lua(&format!("require('neovim_gpui.tabs')._release({buf})"));
    // The source let go: no buffer for the file, no swap file in the way.
    assert_eq!(
        a.lua(&format!("return vim.fn.bufnr({path:?})")),
        Value::from(-1)
    );

    b.call("_import", vec![data, Value::Nil]);
    let lines = b.lua("return vim.api.nvim_buf_get_lines(0, 0, -1, false)");
    assert_eq!(
        lines,
        Value::Array(vec!["one".into(), "two".into(), "three".into()])
    );
    assert_eq!(b.lua("return vim.bo.modified"), Value::from(true));
    assert_eq!(
        b.lua("return vim.api.nvim_buf_get_name(0)"),
        Value::from(path)
    );
    // Undo goes back through both changes, to the saved text, unmodified.
    b.lua("vim.cmd('silent undo')");
    assert_eq!(
        b.lua("return vim.api.nvim_buf_get_lines(0, 0, -1, false)"),
        Value::Array(vec!["one".into(), "two".into()])
    );
    b.lua("vim.cmd('silent undo')");
    assert_eq!(
        b.lua("return vim.api.nvim_buf_get_lines(0, 0, -1, false)"),
        Value::Array(vec!["one".into()])
    );
    assert_eq!(b.lua("return vim.bo.modified"), Value::from(false));
    // The new window's empty buffer made way: one tab.
    let tabs = b.lua("return #require('neovim_gpui.tabs').list()");
    assert_eq!(tabs, Value::from(1));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn streamed_text_is_sent_once_per_turn_and_inputs_call_back() {
    let Some(gui) = start() else { return };
    gui.lua(
        r##"
        local gui = require("neovim_gpui")
        _G.answer = gui.text_model()
        _G.typed, _G.sent = nil, nil
        gui.widget({ id = "chat", title = "Chat", render = function()
          return gui.col({
            gui.markdown({ model = answer }),
            gui.input({ key = "prompt", multiline = true, autofocus = true,
              on_change = function(t) typed = t end,
              on_submit = function(t) sent = t end }),
          })
        end })
        answer:set("# Hi\n\n")
        for i = 1, 50 do answer:append("w" .. i .. " ") end
        "##,
    );
    let mut models = Models::default();
    let mut input = None;
    let batches = gui.ops_until(|ops| {
        ops.iter().any(|op| matches!(op, Op::Model(_))) && tree_of(ops, "chat").is_some()
    });
    let mut changes = 0;
    for op in batches.into_iter().flatten() {
        match op {
            Op::Model(m) => {
                changes += m.changes.len();
                models.apply(m);
            }
            Op::Tree { tree, .. } => tree.visit(&mut |el| {
                if let Element::Input {
                    on_change,
                    on_submit,
                    autofocus,
                    multiline,
                    ..
                } = el
                {
                    input = Some((*on_change, *on_submit, *autofocus, *multiline));
                }
            }),
            _ => {}
        }
    }
    // One set and one append for 50 appends.
    assert_eq!(changes, 2);
    let text = &models.texts.values().next().expect("text model").text;
    assert!(text.starts_with("# Hi\n\nw1 w2 "), "{text}");
    assert!(text.ends_with("w50 "), "{text}");

    let (Some(change), Some(submit), true, true) = input.expect("an input") else {
        panic!("input props: {input:?}");
    };
    gui.call("_event", vec![change.into(), "draft".into()]);
    gui.call("_event", vec![submit.into(), "hello".into()]);
    assert_eq!(
        gui.lua("return { typed, sent }"),
        Value::Array(vec!["draft".into(), "hello".into()])
    );
}

/// Wait until a Lua expression is true, draining ops meanwhile.
fn wait_lua(gui: &Gui, cond: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        gui.ops_for(50);
        if gui.lua(&format!("return {cond}")) == Value::Boolean(true) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {cond}: {}",
            gui.lua("return vim.inspect(require('gpui.agent')._state())")
        );
    }
}

#[test]
fn the_agent_panel_talks_to_an_acp_agent() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("gpui-agent-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("notes.txt");
    std::fs::write(&file, "on disk\n").unwrap();
    let plugin = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    gui.lua(&format!(
        r#"vim.opt.rtp:append({plugin:?}); vim.cmd.cd({dir:?})
        require('gpui.agent').setup({{
          agents = {{ Fake = {{ cmd = {{ vim.v.progpath, '-l', {fake:?} }} }} }},
          store = {store:?},
        }})
        require('neovim_gpui').layout({{ right = {{ 'agent' }} }})
        vim.cmd.edit('notes.txt')
        -- Unsaved text: the agent should read this, not the file on disk.
        vim.api.nvim_buf_set_lines(0, 0, -1, false, {{ 'in the buffer' }})"#,
        dir = dir.to_str().unwrap(),
        fake = format!("{plugin}/plugins/test/agent/fake_agent.lua"),
        store = dir.join("threads").to_str().unwrap(),
    ));
    let state = "require('gpui.agent')._state()";
    gui.lua("require('gpui.agent').send('hello')");
    wait_lua(
        &gui,
        &format!("{state}.status == 'idle' and #{state}.entries >= 6"),
    );
    let kinds = gui.lua(&format!(
        "return vim.tbl_map(function(e) return e.kind end, {state}.entries)"
    ));
    assert_eq!(
        kinds,
        Value::Array(
            ["user", "thought", "plan", "agent", "tool", "agent"]
                .map(Into::into)
                .to_vec()
        )
    );
    // The answer streamed into one Markdown entry, and the agent read the
    // buffer's text.
    assert_eq!(
        gui.lua(&format!(
            "return {state}.entries[4].text .. {state}.entries[6].text"
        )),
        Value::from("You said **hello**.\n\nFirst line: `in the buffer`")
    );
    assert_eq!(
        gui.lua(&format!("return {state}.entries[5].status")),
        Value::from("completed")
    );

    // The tool call's location button, clicked with two splits and the
    // other one the previous window: it opens in the window being edited,
    // keeps the buffer's unsaved text (#298, #299), and leaves the
    // keyboard in the panel.
    let editing = gui.lua(
        r#"local editing = vim.api.nvim_get_current_win()
        vim.cmd('vnew')
        vim.cmd('wincmd p')
        return editing"#,
    );
    gui.lua(
        r#"local errors = {}
        _G.click_errors = errors
        local notify = vim.notify
        vim.notify = function(msg, level, ...)
          if level == vim.log.levels.ERROR then errors[#errors + 1] = msg end
          return notify(msg, level, ...)
        end
        local function find(el)
          if type(el) ~= 'table' then return end
          if el.t == 'button' and type(el.label) == 'string' and el.label == 'notes.txt:1' then
            return el
          end
          for _, v in pairs(el) do
            local found = find(v)
            if found then return found end
          end
        end
        local w = require('neovim_gpui').get_widget('agent')
        local button = assert(find(w._tree), 'no notes.txt:1 button')
        vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'in the buffer', 'two' })
        vim.api.nvim_win_set_cursor(0, { 2, 0 })
        button.on_click({ via = 'mouse' })
        vim.notify = notify"#,
    );
    let ops = gui.ops_for(200);
    assert_eq!(gui.lua("return _G.click_errors"), Value::Array(vec![]));
    assert_eq!(gui.lua("return vim.api.nvim_get_current_win()"), editing);
    assert_eq!(
        gui.lua("return { vim.fn.expand('%:t'), vim.bo.modified, vim.fn.line('.') }"),
        Value::Array(vec!["notes.txt".into(), true.into(), 1.into()])
    );
    assert!(
        !ops.iter().any(|op| matches!(op, Op::FocusEditor)),
        "a click gave the editor the keyboard"
    );
    gui.lua("vim.cmd('only')");

    // An edit asks first; allowing it writes the buffer.
    gui.lua("vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'in the buffer' })");
    gui.lua("vim.cmd('silent write!')");
    // The prompt's buttons answer to Alt+A and Alt+R, so it can be
    // answered from the input, and show those keys after their labels.
    let keys = |ops: &[Op]| {
        let mut keys = Vec::new();
        if let Some(tree) = tree_of(ops, "agent") {
            tree.visit(&mut |el| {
                if let Element::Button {
                    key: Some(k),
                    show_key,
                    ..
                } = el
                {
                    if k == "<M-a>" || k == "<M-r>" {
                        assert!(show_key, "{k} isn't shown on its button");
                    }
                    keys.push(k.clone());
                }
            });
        }
        keys
    };
    gui.lua("require('gpui.agent').send('please edit')");
    let ops = gui.ops_until(|ops| keys(ops).contains(&"<M-a>".to_string()));
    assert!(keys(&ops.concat()).contains(&"<M-r>".to_string()));
    gui.lua("require('gpui.agent')._answer('yes')");
    wait_lua(&gui, &format!("{state}.status == 'idle'"));
    assert_eq!(
        gui.lua("return vim.api.nvim_buf_get_lines(0, 0, -1, false)"),
        Value::Array(vec!["edited by agent".into()])
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "edited by agent\n");

    // A new session starts empty.
    gui.lua("require('gpui.agent').new_session()");
    assert_eq!(gui.lua(&format!("return #{state}.entries")), Value::from(0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_thread_store_made_by_another_window_meanwhile_doesnt_stop_the_prompt() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("gpui-agent-race-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let plugin = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    // Another Neovim makes the thread store's folder between our check and
    // our mkdir(), which then fails with E739 though the folder is there
    // (as when two windows, or two tests, start their first threads at once).
    gui.lua(&format!(
        r#"vim.opt.rtp:append({plugin:?}); vim.cmd.cd({dir:?})
        require('gpui.agent').setup({{
          agents = {{ Fake = {{ cmd = {{ vim.v.progpath, '-l', {fake:?} }} }} }},
          store = {store:?},
        }})
        local mkdir = vim.fn.mkdir
        rawset(vim.fn, 'mkdir', function(path, ...)
          rawset(vim.fn, 'mkdir', mkdir)
          mkdir(path, ...)
          error('Vim:E739: Cannot create directory ' .. path .. ': file already exists')
        end)"#,
        dir = dir.to_str().unwrap(),
        fake = format!("{plugin}/plugins/test/agent/fake_agent.lua"),
        store = dir.join("data/agent-threads").to_str().unwrap(),
    ));
    assert!(ask_agent(&gui, "context please").contains("<editor-state>"));
    // And the thread was saved all the same.
    assert!(dir.join("data/agent-threads/index.json").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_thread_that_cant_be_saved_still_runs_and_warns_once() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("gpui-agent-unsaved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // A file where the thread store's folder should go: nothing can be saved.
    std::fs::write(dir.join("data"), "not a folder").unwrap();
    let plugin = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    gui.lua(&format!(
        r#"vim.opt.rtp:append({plugin:?}); vim.cmd.cd({dir:?})
        require('gpui.agent').setup({{
          agents = {{ Fake = {{ cmd = {{ vim.v.progpath, '-l', {fake:?} }} }} }},
          store = {store:?},
        }})
        _G.warnings = {{}}
        local notify = vim.notify
        vim.notify = function(msg, level, ...)
          if level == vim.log.levels.WARN then table.insert(_G.warnings, msg) end
          return notify(msg, level, ...)
        end"#,
        dir = dir.to_str().unwrap(),
        fake = format!("{plugin}/plugins/test/agent/fake_agent.lua"),
        store = dir.join("data/agent-threads").to_str().unwrap(),
    ));
    let warnings = || match gui.lua("return _G.warnings") {
        Value::Array(list) => list
            .into_iter()
            .map(|v| v.as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    // The first prompt waits for the new session, which saves the thread
    // before it runs the prompt: it runs all the same, and the agent answers.
    assert!(ask_agent(&gui, "context please").contains("<editor-state>"));
    let first = warnings();
    assert_eq!(first.len(), 1, "{first:?}");
    // The warning names the thread (titled by its first prompt) and the
    // folder it couldn't save in.
    let store = dir.join("data/agent-threads");
    assert!(
        first[0].starts_with(&format!(
            "Agent: Couldn't save agent thread \"context please\" in {}, so it won't be there after a restart: ",
            store.display()
        )),
        "{first:?}"
    );
    assert!(first[0].contains("file already exists"), "{first:?}");
    // Later saves (the title, the end of each turn) don't warn again.
    ask_agent(&gui, "hello");
    assert_eq!(warnings().len(), 1, "{:?}", warnings());

    // A store that raises doesn't stop the prompt either, and the new thread
    // warns once with the error.
    gui.lua(
        "local store = require('gpui.agent.store')
        store.put = function() error('disk on fire') end
        store.save_transcript = function() error('disk on fire') end
        require('gpui.agent').new_session()",
    );
    assert!(ask_agent(&gui, "context please").contains("<editor-state>"));
    ask_agent(&gui, "hello");
    let all = warnings();
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all[1].contains("disk on fire"), "{all:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Send a prompt to the fake agent and wait for its answer: the text of the
/// last entry.
fn ask_agent(gui: &Gui, prompt: &str) -> String {
    let state = "require('gpui.agent')._state()";
    let before = gui.lua(&format!("return #{state}.entries"));
    gui.call_lua("require('gpui.agent').send(...)", vec![prompt.into()]);
    wait_lua(
        gui,
        &format!("{state}.status == 'idle' and #{state}.entries > {before} + 1"),
    );
    match gui.lua(&format!("return {state}.entries[#{state}.entries].text")) {
        Value::String(s) => s.into_str().unwrap_or_default(),
        other => panic!("no answer: {other:?}"),
    }
}

#[test]
fn the_agent_panel_gives_the_agent_editor_context() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("gpui-agent-ctx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("notes.txt"), "on disk\n").unwrap();
    std::fs::write(dir.join("other.txt"), "other\n").unwrap();
    let plugin = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    gui.lua(&format!(
        r#"vim.opt.rtp:append({plugin:?}); vim.cmd.cd({dir:?})
        require('gpui.agent').setup({{
          agents = {{ Fake = {{ cmd = {{ vim.v.progpath, '-l', {fake:?} }} }} }},
          store = {store:?},
        }})
        vim.cmd.edit('other.txt')
        vim.cmd('vsplit notes.txt')
        vim.api.nvim_buf_set_lines(0, 0, -1, false, {{ 'typed', 'more' }})
        local ns = vim.api.nvim_create_namespace('test')
        vim.diagnostic.set(ns, 0, {{ {{ lnum = 0, col = 0, message = 'oops', severity = 1, source = 'lint' }} }})"#,
        dir = dir.to_str().unwrap(),
        fake = format!("{plugin}/plugins/test/agent/fake_agent.lua"),
        store = dir.join("threads").to_str().unwrap(),
    ));

    // The first prompt carries a summary of the editor.
    let first = ask_agent(&gui, "context please");
    for want in [
        "<editor-state>",
        "Current file: notes.txt, line 1",
        "- notes.txt (focused, unsaved)",
        "- other.txt",
        "Unsaved changes in: notes.txt",
        "notes.txt: 1 error",
    ] {
        assert!(first.contains(want), "{want:?} missing from:\n{first}");
    }
    // Nothing changed, so the next one doesn't repeat it.
    assert_eq!(ask_agent(&gui, "context again"), "");

    // The Neovim MCP server, run by the agent, answers from this editor.
    assert_eq!(
        ask_agent(&gui, "tool list"),
        "editor_state,diagnostics,document_symbols,workspace_symbols,definition,references,hover,quickfix,open_file"
    );
    assert_eq!(
        ask_agent(&gui, "tool diagnostics {}"),
        "notes.txt:1:1: error: oops [lint]"
    );
    assert!(ask_agent(&gui, "tool editor_state {}").contains("Unsaved changes in: notes.txt"));
    assert!(
        ask_agent(&gui, r#"tool document_symbols {"path":"notes.txt"}"#)
            .starts_with("ERROR No language server")
    );
    assert_eq!(
        ask_agent(&gui, r#"tool open_file {"path":"other.txt","line":1}"#),
        "Opened other.txt"
    );
    assert_eq!(
        gui.lua("return vim.fn.expand('%')"),
        Value::from("other.txt")
    );
    gui.lua("vim.cmd('wincmd p')");

    // A write over unsaved text the agent never read is refused...
    assert!(
        ask_agent(&gui, "write notes.txt clobbered")
            .contains("unsaved changes in the editor that you haven't seen")
    );
    assert_eq!(
        gui.lua("return vim.api.nvim_buf_get_lines(0, 0, -1, false)"),
        Value::Array(vec!["typed".into(), "more".into()])
    );
    // ...and so is one based on a read the user has typed over since.
    gui.lua("vim.cmd('silent write')");
    ask_agent(&gui, "hello"); // reads the attached file
    gui.lua("vim.api.nvim_buf_set_lines(0, 1, 2, false, { 'changed' })");
    assert!(
        ask_agent(&gui, "write notes.txt stale")
            .contains("changed in the editor since you last read it")
    );
    // Once read, the write lands as one undo step, keeping the cursor.
    gui.lua("vim.api.nvim_win_set_cursor(0, { 1, 3 })");
    ask_agent(&gui, "hello");
    assert_eq!(ask_agent(&gui, "write notes.txt typed\nnew\n"), "written");
    assert_eq!(
        std::fs::read_to_string(dir.join("notes.txt")).unwrap(),
        "typed\nnew\n"
    );
    assert_eq!(
        gui.lua("return vim.api.nvim_win_get_cursor(0)"),
        Value::Array(vec![1.into(), 3.into()])
    );
    gui.lua("vim.cmd('silent undo')");
    assert_eq!(
        gui.lua("return vim.api.nvim_buf_get_lines(0, 0, -1, false)"),
        Value::Array(vec!["typed".into(), "changed".into()])
    );

    // Commands run in the panel's terminals; output is capped from the start.
    assert_eq!(
        ask_agent(&gui, "run printf 'a\\nb'; exit 3"),
        "exit 3 truncated false output a\nb"
    );
    let long = ask_agent(&gui, "run seq 1 100");
    assert!(long.starts_with("exit 0 truncated true output "), "{long}");
    assert!(long.ends_with("99\n100\n"), "{long}");

    // A visual selection goes along with the prompt.
    gui.lua("vim.cmd('normal! ggVj')");
    let sel = ask_agent(&gui, "context selection");
    assert!(sel.contains("#L1-2\ntyped\nchanged"), "{sel}");
    assert!(sel.contains("Selected: lines 1-2 of notes.txt"), "{sel}");
    // So does one made with keys, then Ctrl+W into the dock (#95): the GUI
    // focuses the panel and the selection stays.
    gui.lua("vim.cmd('normal! \\27')");
    block_on(gui.nvim.input("ggVj<C-w>h")).expect("input");
    assert!(
        gui.ops_for(300)
            .iter()
            .any(|op| matches!(op, Op::Wincmd { dir, widget: None } if dir == "h"))
    );
    gui.call("_focus", vec!["agent".into()]);
    assert_eq!(gui.lua("return vim.fn.mode()"), Value::from("V"));
    let sel = ask_agent(&gui, "context selection");
    assert!(sel.contains("#L1-2\ntyped\nchanged"), "{sel}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ui_select_and_input_go_to_the_quick_pick() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"
        _G.got = {}
        vim.ui.select({ { n = "a" }, { n = "b" } }, {
          prompt = "Pick:", format_item = function(i) return "item " .. i.n end,
        }, function(item, idx) got.select = item and (item.n .. idx) or "none" end)
        vim.ui.input({ prompt = "Name: ", default = "x" }, function(t) got.input = t or "none" end)
        "#,
    );
    let mut specs = Vec::new();
    gui.ops_until(|ops| {
        specs = ops
            .iter()
            .filter_map(|op| match op {
                Op::Picker(p) => Some(p.clone()),
                _ => None,
            })
            .collect();
        specs.len() == 2
    });
    assert_eq!(specs[0].items, ["item a", "item b"]);
    assert_eq!(specs[0].prompt.as_deref(), Some("Pick:"));
    assert!(specs[1].input);
    assert_eq!(specs[1].default.as_deref(), Some("x"));
    gui.call("_picked", vec![specs[0].id.into(), 2.into()]);
    gui.call("_picked", vec![specs[1].id.into(), Value::Nil]);
    assert_eq!(
        gui.lua("return { got.select, got.input }"),
        Value::Array(vec!["b2".into(), "none".into()])
    );
}

#[test]
fn agents_install_from_the_registry_and_run() {
    let dir = temp_dir().join(format!("gpui-registry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("pkg")).unwrap();
    let fake = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/test/agent/fake_agent.lua"
    );
    // A "binary" agent: an archive with a script that runs the fake agent.
    let nvim = std::env::var("NVIM_GPUI_NVIM").unwrap_or_else(|_| "nvim".into());
    let script = dir.join("pkg/fake-agent");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nexec {nvim} -l {fake} \"$@\"\n"),
    )
    .unwrap();
    let archive = dir.join("fake.tar.gz");
    let ok = std::process::Command::new("tar")
        .args([
            "-czf",
            archive.to_str().unwrap(),
            "-C",
            dir.join("pkg").to_str().unwrap(),
            "fake-agent",
        ])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        eprintln!("skipping: no tar");
        return;
    }
    let sum = std::process::Command::new("sha256sum")
        .arg(&archive)
        .output();
    let Ok(sum) = sum else {
        eprintln!("skipping: no sha256sum");
        return;
    };
    let sum = String::from_utf8_lossy(&sum.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();
    let target = serde_json::json!({
        "archive": format!("file://{}", archive.display()),
        "cmd": "./fake-agent",
        "sha256": sum,
    });
    let mut binary = serde_json::Map::new();
    for platform in [
        "linux-x86_64",
        "linux-aarch64",
        "linux-x86_64-musl",
        "linux-aarch64-musl",
        "darwin-aarch64",
        "darwin-x86_64",
    ] {
        binary.insert(platform.into(), target.clone());
    }
    let mut bad = target.clone();
    bad["sha256"] = serde_json::json!("00".repeat(32));
    let mut bad_binary = serde_json::Map::new();
    for platform in binary.keys() {
        bad_binary.insert(platform.clone(), bad.clone());
    }
    let registry = serde_json::json!({
        "version": "1.0.0",
        "agents": [
            { "id": "fake", "name": "Fake Agent", "version": "1.0.0", "description": "For tests",
              "distribution": { "binary": binary } },
            { "id": "tampered", "name": "Tampered", "version": "1.0.0",
              "distribution": { "binary": bad_binary } },
            { "id": "nowhere", "name": "Nowhere", "version": "1.0.0",
              "distribution": { "binary": { "plan9-mips": target } } },
        ]
    });
    let reg_file = dir.join("registry.json");
    std::fs::write(&reg_file, registry.to_string()).unwrap();

    let env = vec![
        ("XDG_DATA_HOME".into(), dir.join("data").into_os_string()),
        ("XDG_CACHE_HOME".into(), dir.join("cache").into_os_string()),
    ];
    let Some(gui) = start_with(env) else { return };
    let plugin = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    gui.lua(&format!(
        "vim.opt.rtp:append({plugin:?}); vim.cmd.cd({:?})
        require('gpui.agent').setup({{ agents = {{}}, registry = {:?} }})",
        dir.to_str().unwrap(),
        reg_file.to_str().unwrap(),
    ));
    let state = "require('gpui.agent')._state()";
    gui.lua("require('gpui.agent').browse()");
    wait_lua(&gui, &format!("{state}.registry.count == 3"));
    assert_eq!(
        gui.lua(&format!("return {state}.view")),
        Value::from("registry")
    );
    // Can't install for another platform.
    assert_eq!(
        gui.lua("local r = require('gpui.agent.registry'); return r.method({ distribution = { binary = { ['plan9-mips'] = {} } } }) == nil"),
        Value::Boolean(true)
    );

    // A download whose checksum doesn't match isn't installed.
    gui.lua("require('gpui.agent').install('tampered')");
    wait_lua(&gui, &format!("{state}.registry.error ~= nil"));
    assert!(
        gui.lua(&format!("return {state}.registry.error"))
            .as_str()
            .unwrap()
            .contains("checksum")
    );
    assert_eq!(
        gui.lua("return require('gpui.agent.registry').installed().tampered == nil"),
        Value::Boolean(true)
    );

    gui.lua("require('gpui.agent').install('fake')");
    wait_lua(
        &gui,
        &format!("{state}.agent == 'Fake Agent' and {state}.view == 'chat'"),
    );
    // Remembered, and it runs.
    assert_eq!(
        gui.lua("return require('gpui.agent.registry').selected()"),
        Value::from("Fake Agent")
    );
    gui.lua("require('gpui.agent').send('hi')");
    wait_lua(
        &gui,
        &format!("{state}.status == 'idle' and #{state}.entries >= 4"),
    );
    assert_eq!(
        gui.lua(&format!("return {state}.entries[4].text")),
        Value::from("You said **hi**.")
    );

    gui.lua("require('gpui.agent').uninstall('fake')");
    assert_eq!(
        gui.lua("return require('gpui.agent.registry').installed().fake == nil"),
        Value::Boolean(true)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn buffer_win(el: &Element) -> Option<Option<u64>> {
    match el {
        Element::Buffer { win } => Some(*win),
        Element::Col(c) | Element::Row(c) => c.children.iter().find_map(buffer_win),
        Element::Tabs { body, .. } => body.children.iter().find_map(buffer_win),
        _ => None,
    }
}

/// `gui.buffer{}`: an external window, open only while the widget shows,
/// reopened when something else closes it, and told when `:q` closes it.
#[test]
fn buffer_elements_open_external_windows_while_shown() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"
        local gui = require("neovim_gpui")
        _G.buf = vim.api.nvim_create_buf(false, true)
        _G.closed = {}
        _G.w = gui.widget({ id = "view", title = "View" })
        _G.render = function()
          w:set(gui.tab_view({
            items = { { key = "1", label = "one" } },
            active = "1",
            gui.buffer({ buf = buf, on_close = function(info) table.insert(closed, info.current) end }),
          }))
        end
        render()
        "#,
    );
    let ops = gui.ops_until(|ops| tree_of(ops, "view").is_some()).concat();
    let tree = tree_of(&ops, "view").unwrap();
    assert!(matches!(tree, Element::Tabs { items, .. } if items.len() == 1 && items[0].key == "1"));
    assert_eq!(buffer_win(tree), Some(None), "hidden: no window");

    // Shown: the window opens, external, showing the buffer.
    gui.call("_visible", vec!["view".into(), true.into()]);
    let ops = gui.ops_until(|ops| tree_of(ops, "view").is_some()).concat();
    let win = buffer_win(tree_of(&ops, "view").unwrap())
        .flatten()
        .expect("a window once shown");
    let info = gui.lua(&format!(
        "local c = vim.api.nvim_win_get_config({win}) \
         return {{ c.external, vim.api.nvim_win_get_buf({win}) == buf }}"
    ));
    assert_eq!(info, Value::Array(vec![true.into(), true.into()]));

    // Something else closes it (:only from the editor): it's reported, not
    // as the current window.
    gui.lua("vim.cmd('only')");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(gui.lua("return closed"), Value::Array(vec![false.into()]));
    // The plugin renders again: a new window.
    gui.lua("render()");
    let ops = gui.ops_until(|ops| tree_of(ops, "view").is_some()).concat();
    let win2 = buffer_win(tree_of(&ops, "view").unwrap())
        .flatten()
        .unwrap();
    assert_ne!(win, win2);

    // :q in it: reported as the current window.
    gui.lua(&format!(
        "vim.api.nvim_set_current_win({win2}); vim.cmd('quit')"
    ));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        gui.lua("return closed"),
        Value::Array(vec![false.into(), true.into()])
    );

    // Hidden: closed, and the buffer lives on.
    gui.lua("render()");
    let ops = gui.ops_until(|ops| tree_of(ops, "view").is_some()).concat();
    let win3 = buffer_win(tree_of(&ops, "view").unwrap())
        .flatten()
        .unwrap();
    gui.call("_visible", vec!["view".into(), false.into()]);
    let state = gui.lua(&format!(
        "return {{ vim.api.nvim_win_is_valid({win3}), vim.api.nvim_buf_is_valid(buf), #closed }}"
    ));
    assert_eq!(
        state,
        Value::Array(vec![false.into(), true.into(), 2.into()])
    );
}

/// Clicking in one widget while the cursor is in another's window moves it
/// back to the editor first.
#[test]
fn handlers_leave_other_widgets_windows() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"
        local gui = require("neovim_gpui")
        local buf = vim.api.nvim_create_buf(false, true)
        _G.editor_win = vim.api.nvim_get_current_win()
        _G.term = gui.widget({ id = "term", render = function() return gui.buffer({ buf = buf }) end })
        _G.seen = nil
        gui.widget({ id = "other", render = function()
          return gui.button({ label = "Go", on_click = function() seen = vim.api.nvim_get_current_win() end })
        end })
        "#,
    );
    gui.call("_visible", vec!["term".into(), true.into()]);
    let ops = gui
        .ops_until(|ops| {
            tree_of(ops, "other").is_some()
                && tree_of(ops, "term")
                    .and_then(buffer_win)
                    .flatten()
                    .is_some()
        })
        .concat();
    let win = tree_of(&ops, "term")
        .and_then(buffer_win)
        .flatten()
        .unwrap();
    gui.lua(&format!("vim.api.nvim_set_current_win({win})"));
    let (_, handler) = find_button(tree_of(&ops, "other").unwrap()).unwrap();
    gui.call("_event", vec![handler.into(), Value::Nil]);
    assert_eq!(gui.lua("return seen == editor_win"), true.into());
}

/// Run a Lua spec with `nvim --headless -l`; it prints "ok" or "… passed"
/// as its last line when it passes.
fn run_spec(path: &str) {
    let out = match std::process::Command::new("nvim")
        .args(["--headless", "--clean", "-l", path])
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .output()
    {
        Ok(out) => out,
        Err(err) => {
            eprintln!("skipping: {err}");
            return;
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    // `print` in `nvim -l` goes to stderr.
    assert!(
        out.status.success()
            && [stdout.trim_end(), stderr.trim_end()].iter().any(|out| {
                let last = out.lines().last().unwrap_or("");
                last.ends_with("ok") || last.contains("passed")
            }),
        "{path} failed:\n{stdout}\n{stderr}"
    );
}

#[test]
fn the_lua_api_works_through_the_testing_module() {
    run_spec("crates/nvim-ui/tests/lua/api_spec.lua");
}

#[test]
fn a_new_window_gets_what_the_plugins_set_up() {
    run_spec("crates/nvim-ui/tests/lua/resend_spec.lua");
}

#[test]
fn a_new_window_starts_with_no_panel_shown_and_gets_open_notifications() {
    run_spec("crates/nvim-ui/tests/lua/reconnect_state_spec.lua");
}

#[test]
fn the_agent_client_reads_messages_split_across_pieces() {
    run_spec("plugins/test/agent/acp_spec.lua");
}

#[test]
fn the_agent_panels_filters_keep_their_text_on_enter() {
    run_spec("plugins/test/agent/filters_spec.lua");
}

#[test]
fn the_git_explorer_passes_its_own_tests() {
    run_spec("plugins/test/git-explorer/git_explorer_spec.lua");
}

#[test]
fn the_branch_picker_passes_its_own_tests() {
    run_spec("plugins/test/branch-picker/branch_picker_spec.lua");
}

#[test]
fn the_file_tree_passes_its_own_tests() {
    run_spec("plugins/test/file-tree/file_tree_spec.lua");
}

#[test]
fn the_debug_panel_passes_its_own_tests() {
    run_spec("plugins/test/debug/debug_spec.lua");
}

#[test]
fn the_lsp_status_panel_passes_its_own_tests() {
    run_spec("plugins/test/lsp-status/lsp_status_spec.lua");
}

#[test]
fn the_markdown_preview_passes_its_own_tests() {
    run_spec("plugins/test/markdown-preview/markdown_preview_spec.lua");
}

#[test]
fn the_outline_passes_its_own_tests() {
    run_spec("plugins/test/outline/outline_spec.lua");
}

#[test]
fn the_problems_panel_passes_its_own_tests() {
    run_spec("plugins/test/problems/problems_spec.lua");
}

#[test]
fn the_registers_panel_passes_its_own_tests() {
    run_spec("plugins/test/registers/registers_spec.lua");
}

#[test]
fn the_search_panel_passes_its_own_tests() {
    run_spec("plugins/test/search/search_spec.lua");
}

#[test]
fn a_search_browse_after_a_reconnect_adds_a_jump() {
    run_spec("plugins/test/search/reconnect_jump_spec.lua");
}

#[test]
fn the_task_panel_passes_its_own_tests() {
    run_spec("plugins/test/tasks/tasks_spec.lua");
}

#[test]
fn the_terminal_panel_passes_its_own_tests() {
    run_spec("plugins/test/terminal/terminal_spec.lua");
}

#[test]
fn the_test_panel_passes_its_own_tests() {
    run_spec("plugins/test/tests/tests_spec.lua");
}

#[test]
fn the_undo_history_passes_its_own_tests() {
    run_spec("plugins/test/undo-history/undo_history_spec.lua");
}

#[test]
fn every_panel_command_focuses_toggles_and_closes() {
    run_spec("plugins/test/panel-commands/panel_commands_spec.lua");
}

#[test]
fn whole_trees_keep_expansion_and_reveal_paths_load_through_the_gui() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"
        local gui = require("neovim_gpui")
        _G.tree = gui.tree_model({
          load = function(key, done)
            done({ { key = key .. "/1", has_children = true }, { key = key .. "/2" } })
          end,
          on_expand = function(a) _G.expanded = (_G.expanded or "") .. a.key .. ":" .. a.via .. " " end,
        })
        tree:set({ { key = "a", has_children = true }, { key = "b", expanded = true, children = { { key = "b/x" } } } })
        tree:reveal("a/1/2", { path = { "a", "a/1" } })
        "#,
    );
    let mut models = Models::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    let rows = loop {
        assert!(Instant::now() < deadline, "timed out");
        for op in gui.ops_for(100) {
            if let Op::Model(m) = op {
                let id = m.model;
                let effects = models.apply(m);
                for key in effects.load {
                    gui.call("_load", vec![id.into(), key.into()]);
                }
                for (key, expanded) in effects.expanded {
                    gui.call(
                        "_expanded",
                        vec![id.into(), key.into(), expanded.into(), "reveal".into()],
                    );
                }
            }
        }
        if let Some(tree) = models.trees.values_mut().next()
            && tree.reveal.is_some()
        {
            break tree
                .rows()
                .iter()
                .map(|r| format!("{}{}", "  ".repeat(r.depth), r.key))
                .collect::<Vec<_>>();
        }
    };
    assert_eq!(
        rows,
        [
            "a",
            "  a/1",
            "    a/1/1",
            "    a/1/2",
            "  a/2",
            "b",
            "  b/x"
        ]
    );
    assert_eq!(
        gui.lua("return _G.expanded"),
        Value::from("a:reveal a/1:reveal ")
    );
    assert_eq!(
        gui.lua("return { tree:is_expanded('a'), tree:is_expanded('a/1'), tree:is_expanded('b') }"),
        Value::Array(vec![true.into(), true.into(), true.into()])
    );
}

/// Set up the agent panel against the fake agent, keeping its threads and
/// the fake agent's sessions in `dir`. Two agents: "Fake" reloads sessions
/// with replay, "Plain" can't reload them at all.
fn agent_panel_in(gui: &Gui, dir: &std::path::Path, cwd: &std::path::Path, extra: &str) {
    let plugin = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let fake = format!("{plugin}/plugins/test/agent/fake_agent.lua");
    let sessions = dir.join("fake-sessions.json");
    gui.lua(&format!(
        r#"vim.opt.rtp:append({plugin:?}); vim.cmd.cd({cwd:?})
        local fake = {{ vim.v.progpath, '-l', {fake:?} }}
        require('gpui.agent').setup({{
          agents = {{
            Fake = {{ cmd = fake, env = {{ FAKE_AGENT_STORE = {sessions:?} }} }},
            Plain = {{ cmd = fake, env = {{ FAKE_AGENT_STORE = {sessions:?}, FAKE_AGENT_CAPS = 'none' }} }},
          }},
          agent = 'Fake',
          store = {store:?},
          {extra}
        }})"#,
        cwd = cwd.to_str().unwrap(),
        sessions = sessions.to_str().unwrap(),
        store = dir.join("threads").to_str().unwrap(),
    ));
}

fn lua_str(gui: &Gui, code: &str) -> String {
    match gui.lua(code) {
        Value::String(s) => s.into_str().unwrap_or_default(),
        other => panic!("{code}: not a string: {other:?}"),
    }
}

#[test]
fn agent_threads_run_side_by_side_and_come_back() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("gpui-threads-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("notes.txt"), "first line\n").unwrap();
    agent_panel_in(&gui, &dir, &dir, "");
    let state = "require('gpui.agent')._state()";
    let ap = "require('gpui.agent')";

    // A first thread; the agent names it.
    ask_agent(&gui, "hello");
    wait_lua(&gui, &format!("{state}.title == 'Fake: hello'"));
    let first = lua_str(&gui, &format!("return {state}.thread"));

    // A second thread runs while the first is shown: its permission
    // request waits in the background, and says so.
    gui.lua(&format!("{ap}.new_thread()"));
    let second = lua_str(&gui, &format!("return {state}.thread"));
    assert_ne!(first, second);
    gui.lua("vim.cmd.edit('notes.txt')");
    gui.lua(&format!("{ap}.send('please edit')"));
    gui.lua(&format!("{ap}.open({first:?})"));
    wait_lua(&gui, &format!("{state}.threads[{second:?}].waiting"));
    assert_eq!(lua_str(&gui, &format!("return {state}.thread")), first);
    assert_eq!(
        gui.lua("return vim.tbl_contains(vim.tbl_map(function(e) return e.kind end, require('gpui.agent')._state().entries), 'permission')"),
        Value::Boolean(false),
        "the first thread shows none of the second's"
    );
    gui.lua(&format!("{ap}._answer('yes', {second:?})"));
    wait_lua(
        &gui,
        &format!(
            "{state}.threads[{second:?}].status == 'idle' and not {state}.threads[{second:?}].waiting"
        ),
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("notes.txt")).unwrap(),
        "edited by agent\n"
    );
    assert_eq!(
        gui.lua(&format!("return {state}.threads[{second:?}].unread")),
        Value::Boolean(true)
    );

    // Both are in the store, and come back after a restart: the agent
    // replays the conversation.
    gui.lua(&format!("{ap}._forget_all()"));
    assert_eq!(
        gui.lua(&format!(
            "return {state}.threads[{first:?}] == nil and {state}.threads[{second:?}] == nil"
        )),
        Value::Boolean(true)
    );
    let rows = format!("{ap}._thread_rows(false)");
    assert_eq!(gui.lua(&format!("return #{rows}")), Value::from(2));
    gui.lua(&format!("{ap}.open({first:?})"));
    wait_lua(
        &gui,
        &format!("{state}.status == 'idle' and #{state}.entries >= 2"),
    );
    assert_eq!(
        gui.lua(&format!(
            "local e = {state}.entries; return {{ e[1].kind, e[1].text, e[2].kind, e[2].text, e[1].replayed }}"
        )),
        Value::Array(vec![
            "user".into(),
            "hello".into(),
            "agent".into(),
            "Answer to hello".into(),
            true.into(),
        ])
    );
    // ...and goes on in the same session.
    let session = lua_str(&gui, &format!("return {state}.session"));
    ask_agent(&gui, "again");
    assert_eq!(lua_str(&gui, &format!("return {state}.session")), session);

    // A session started outside the panel (in the agent's own CLI) shows in
    // the history once the agent lists it.
    let sessions_file = dir.join("fake-sessions.json");
    let mut sessions: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&sessions_file).unwrap()).unwrap();
    sessions["cli-1"] = serde_json::json!({ "cwd": dir.to_str().unwrap(), "title": "From the CLI", "history": [
        { "role": "user", "text": "cli prompt" }, { "role": "agent", "text": "cli answer" }
    ] });
    std::fs::write(&sessions_file, sessions.to_string()).unwrap();
    gui.lua(&format!("{ap}.history()"));
    wait_lua(
        &gui,
        &format!("#vim.tbl_filter(function(r) return r.listed end, {rows}) == 1"),
    );
    gui.lua(&format!("{ap}.open('cli-1')"));
    wait_lua(
        &gui,
        &format!("{state}.status == 'idle' and #{state}.entries >= 2"),
    );
    assert_eq!(
        lua_str(&gui, &format!("return {state}.entries[2].text")),
        "cli answer"
    );
    assert_eq!(
        lua_str(&gui, &format!("return {state}.title")),
        "From the CLI"
    );

    // An agent that can't reload a conversation: the thread is still there,
    // to read (from the panel's own copy) or delete.
    gui.lua(&format!("{ap}.new_thread({{ agent = 'Plain' }})"));
    let plain = lua_str(&gui, &format!("return {state}.thread"));
    ask_agent(&gui, "plain question");
    gui.lua(&format!("{ap}._forget_all()"));
    gui.lua(&format!("{ap}.open({plain:?})"));
    wait_lua(&gui, &format!("{state}.readonly ~= nil"));
    let readonly = lua_str(&gui, &format!("return {state}.readonly"));
    assert!(readonly.contains("can't reopen"), "{readonly}");
    assert_eq!(
        lua_str(&gui, &format!("return {state}.entries[1].text")),
        "plain question"
    );
    assert_eq!(
        gui.lua(&format!(
            "return vim.tbl_filter(function(r) return r.id == {plain:?} end, {rows})[1].reload"
        )),
        Value::from("none")
    );

    // Continuing it in a new thread carries the old conversation along.
    gui.lua(&format!(
        "{ap}.new_thread({{ agent = 'Fake', seed = 'User: plain question' }})"
    ));
    let seeded = ask_agent(&gui, "context seeded");
    assert!(seeded.contains("<earlier-thread>"), "{seeded}");
    assert!(seeded.contains("User: plain question"), "{seeded}");
    assert!(!ask_agent(&gui, "context again").contains("<earlier-thread>"));

    // A thread open in another window (another live Neovim) isn't opened
    // twice.
    gui.lua(&format!("{ap}._forget_all()"));
    gui.lua(&format!("require('gpui.agent.store').put({second:?}, {{ owner = vim.fn.jobpid(vim.fn.jobstart({{ 'sleep', '30' }})) }})"));
    assert_eq!(
        gui.lua(&format!("return {ap}.open({second:?}) == nil")),
        Value::Boolean(true)
    );
    assert_eq!(
        gui.lua(&format!("return {state}.threads[{second:?}] == nil")),
        Value::Boolean(true)
    );

    // Rename and delete.
    gui.lua(&format!("{ap}.rename({first:?}, 'Renamed')"));
    assert_eq!(
        gui.lua(&format!(
            "return require('gpui.agent.store').get({first:?}).title"
        )),
        Value::from("Renamed")
    );
    gui.lua(&format!("{ap}.delete({plain:?}, true)"));
    assert_eq!(
        gui.lua(&format!(
            "return require('gpui.agent.store').get({plain:?}) == nil"
        )),
        Value::Boolean(true)
    );
    assert_eq!(
        gui.lua(&format!("return {state}.thread ~= {plain:?}")),
        Value::Boolean(true)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn a_worktree_thread_works_in_its_own_checkout_and_tab_page() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("gpui-worktree-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    std::fs::write(repo.join("file.txt"), "original\n").unwrap();
    std::fs::write(repo.join("sub/inner.txt"), "inner\n").unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(
        &repo,
        &["-c", "user.email=t@t", "-c", "user.name=t", "add", "."],
    );
    git(
        &repo,
        &[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "init",
        ],
    );
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["config", "user.name", "t"]);
    // Untracked, so only the setup's copy brings it; and a change the
    // thread carries over.
    std::fs::write(repo.join(".env"), "SECRET=1\n").unwrap();
    std::fs::write(repo.join("file.txt"), "typed in main\n").unwrap();
    agent_panel_in(
        &gui,
        &dir,
        &repo.join("sub"),
        "worktree = { setup = { copy = { '.env' }, run = 'echo ran > setup.txt' } },",
    );
    let state = "require('gpui.agent')._state()";
    let ap = "require('gpui.agent')";
    let plain = {
        ask_agent(&gui, "plain hello");
        lua_str(&gui, &format!("return {state}.thread"))
    };

    gui.lua(&format!(
        "{ap}.new_worktree_thread({{ branch = 'agent/test', carry = true }})"
    ));
    let wt = repo.join(".worktrees/agent-test");
    let id = lua_str(&gui, &format!("return {state}.thread"));
    assert!(wt.is_dir());
    // The thread works in the same subfolder of its checkout, in a tab page
    // of its own named after the branch.
    assert_eq!(
        lua_str(&gui, &format!("return {state}.cwd")),
        wt.join("sub").to_str().unwrap()
    );
    assert_eq!(
        gui.lua("return #vim.api.nvim_list_tabpages()"),
        Value::from(2)
    );
    assert_eq!(
        lua_str(&gui, "return vim.fn.getcwd()"),
        wt.join("sub").to_str().unwrap()
    );
    assert_eq!(
        lua_str(&gui, "return vim.t.neovim_gpui_label"),
        "agent/test"
    );
    assert_eq!(
        std::fs::read_to_string(wt.join("file.txt")).unwrap(),
        "typed in main\n"
    );
    // The main checkout doesn't see it.
    assert_eq!(
        git(&repo, &["status", "--porcelain"]),
        "M file.txt\n?? .env".trim()
    );
    wait_lua(
        &gui,
        &format!(
            "{state}.entries[1] and {state}.entries[1].kind == 'setup' and vim.uv.fs_stat({:?}) ~= nil",
            wt.join("setup.txt").to_str().unwrap()
        ),
    );
    assert_eq!(
        std::fs::read_to_string(wt.join(".env")).unwrap(),
        "SECRET=1\n"
    );

    // The agent's session runs in the worktree, and its edits land there.
    let target = wt.join("file.txt");
    let write = format!("write {} by the agent\n", target.to_str().unwrap());
    // Let the setup's note be followed by the answer.
    wait_lua(&gui, &format!("{state}.status == 'idle'"));
    assert_eq!(ask_agent(&gui, &write), "written");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "by the agent");
    assert_eq!(
        std::fs::read_to_string(repo.join("file.txt")).unwrap(),
        "typed in main\n"
    );
    // The Neovim tools take relative paths from the thread's checkout.
    let opened = ask_agent(&gui, r#"tool open_file {"path":"../file.txt"}"#);
    assert!(
        opened.ends_with(".worktrees/agent-test/file.txt"),
        "{opened}"
    );
    assert_eq!(
        lua_str(&gui, "return vim.fn.expand('%:p')"),
        target.to_str().unwrap()
    );
    gui.lua(&format!("{ap}.commit(nil, 'agent work')"));
    assert_eq!(
        gui.lua(&format!(
            "return {{ #{state}.changes.committed, #{state}.changes.uncommitted }}"
        )),
        Value::Array(vec![3.into(), 0.into()]), // file.txt, .env and setup.txt
    );

    // Tab pages and threads go together.
    gui.lua("vim.cmd('tabnext 1')");
    assert_eq!(lua_str(&gui, &format!("return {state}.thread")), plain);
    assert_eq!(
        lua_str(&gui, "return vim.fn.getcwd()"),
        repo.join("sub").to_str().unwrap()
    );
    gui.lua(&format!("{ap}.open({id:?})"));
    assert_eq!(gui.lua("return vim.fn.tabpagenr()"), Value::from(2));

    // Merging waits for a clean main checkout, then brings the work over.
    gui.lua(&format!("{ap}.merge(nil, true)"));
    assert!(
        lua_str(
            &gui,
            &format!("return {state}.entries[#{state}.entries].text")
        )
        .contains("uncommitted changes")
    );
    git(&repo, &["checkout", "file.txt"]);
    std::fs::remove_file(repo.join(".env")).unwrap();
    gui.lua(&format!("{ap}.merge(nil, true)"));
    assert!(
        lua_str(
            &gui,
            &format!("return {state}.entries[#{state}.entries].text")
        )
        .starts_with("Merged agent/test into main")
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("file.txt")).unwrap(),
        "by the agent"
    );

    // Archiving takes the worktree off disk but keeps the branch;
    // reopening puts it back, with its tab page and conversation.
    std::fs::write(wt.join("scratch.txt"), "wip\n").unwrap();
    gui.lua(&format!("{ap}.archive({id:?}, {{ dirty = 'commit' }})"));
    assert!(!wt.exists());
    assert_eq!(
        gui.lua("return #vim.api.nvim_list_tabpages()"),
        Value::from(1)
    );
    assert_eq!(lua_str(&gui, &format!("return {state}.thread")), plain);
    git(&repo, &["rev-parse", "--verify", "agent/test"]);
    gui.lua(&format!("{ap}.open({id:?})"));
    wait_lua(
        &gui,
        &format!("{state}.status == 'idle' and #{state}.entries >= 2"),
    );
    assert!(wt.join("scratch.txt").is_file());
    assert_eq!(
        gui.lua("return #vim.api.nvim_list_tabpages()"),
        Value::from(2)
    );
    assert_eq!(
        lua_str(&gui, &format!("return {state}.entries[1].kind")),
        "user"
    );

    // Deleting removes the worktree and the branch.
    gui.lua(&format!("{ap}.delete({id:?}, true)"));
    assert!(!wt.exists());
    assert!(
        std::process::Command::new("git")
            .args(["rev-parse", "--verify", "--quiet", "agent/test"])
            .current_dir(&repo)
            .status()
            .map(|s| !s.success())
            .unwrap()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tab_pages_can_be_named_and_folders_label_their_tabs() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("nvim-gpui-roots-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("wt")).unwrap();
    std::fs::write(dir.join("main.rs"), "a\n").unwrap();
    std::fs::write(dir.join("wt/main.rs"), "b\n").unwrap();
    let d = dir.to_str().unwrap();
    gui.lua(&format!(
        r#"vim.cmd.cd({d:?})
        require('neovim_gpui').tabs.set_roots({{ [{d:?}] = 'main', [{d:?} .. '/wt'] = 'agent/x' }})
        vim.cmd.edit('main.rs')
        vim.cmd.edit('wt/main.rs')
        vim.cmd('tabnew'); vim.t.neovim_gpui_label = 'agent/x'
        vim.cmd.tcd('wt'); vim.cmd.edit({d:?} .. '/main.rs')
        require('neovim_gpui').tabs.refresh()"#
    ));
    let mut last = None;
    for op in gui.ops_for(300) {
        if let Op::Tabs { wins, labels, .. } = op {
            last = Some((wins, labels));
        }
    }
    let (wins, labels) = last.expect("no tabs op");
    let tab = gui
        .lua("return vim.api.nvim_get_current_tabpage()")
        .as_i64()
        .unwrap();
    assert_eq!(labels.get(&tab).map(String::as_str), Some("agent/x"));
    // In the worktree's tab page, the main checkout's file says where it's from.
    let main = wins[0].tabs.iter().find(|t| t.name == "main.rs").unwrap();
    assert_eq!(main.desc.as_deref(), Some("main"));
    gui.lua("vim.cmd('tabnext 1')");
    let mut last = None;
    for op in gui.ops_for(300) {
        if let Op::Tabs { wins, .. } = op {
            last = Some(wins);
        }
    }
    let wins = last.expect("no tabs op");
    let descs: Vec<_> = wins[0]
        .tabs
        .iter()
        .filter(|t| t.name == "main.rs")
        .map(|t| t.desc.clone())
        .collect();
    assert_eq!(descs, [None, Some("agent/x".to_string())]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_in_two_splits_gets_no_folder_hint() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("nvim-gpui-hint-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("other")).unwrap();
    for f in ["src/main.rs", "src/shapes.rs", "other/main.rs"] {
        std::fs::write(dir.join(f), "x\n").unwrap();
    }
    let d = dir.to_str().unwrap();
    // One main.rs and one shapes.rs, shapes.rs shown in two splits.
    gui.lua(&format!(
        r#"vim.cmd.cd({d:?})
        vim.cmd.edit('src/main.rs')
        vim.cmd.vsplit('src/shapes.rs')
        vim.cmd.split()"#
    ));
    let (wins, _) = tabs_op(&gui);
    assert_eq!(wins.len(), 3);
    for w in &wins {
        for t in &w.tabs {
            assert_eq!(t.desc, None, "{} in window {}", t.name, w.win);
        }
    }
    // A second main.rs: now both get their folders.
    gui.lua("vim.cmd.edit('other/main.rs')");
    let (wins, _) = tabs_op(&gui);
    let mut descs: Vec<_> = wins
        .iter()
        .flat_map(|w| &w.tabs)
        .filter(|t| t.name == "main.rs")
        .map(|t| t.desc.clone())
        .collect();
    descs.sort();
    descs.dedup();
    assert_eq!(descs, [Some("other".to_string()), Some("src".to_string())]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The latest tabs op: the strips, and the layouts' names by tab page.
fn tabs_op(gui: &Gui) -> (Vec<gui_model::protocol::WinTabs>, HashMap<i64, String>) {
    let mut last = None;
    for op in gui.ops_for(200) {
        if let Op::Tabs { wins, names, .. } = op {
            last = Some((wins, names));
        }
    }
    last.expect("no tabs op")
}

#[test]
fn url_buffers_get_readable_tabs_and_stand_ins_get_none() {
    let Some(gui) = start() else { return };
    // Buffers named the way fugitive and diffview name theirs.
    gui.lua(
        r#"local function open(name, bt, ft)
          vim.cmd.enew()
          local b = vim.api.nvim_get_current_buf()
          vim.bo[b].buftype = bt
          vim.api.nvim_buf_set_name(b, name)
          if ft then vim.bo[b].filetype = ft end
          vim.api.nvim_buf_set_lines(b, 0, -1, false, { "x" })
          vim.bo[b].modified = false
        end
        local git = "fugitive:///repo/.git"
        open(git .. "//", "nowrite", "fugitive")
        open(git .. "//0/src/menu.rs", "")
        open(git .. "//c3e5a926a1bf9d5939118e929dafec3aad1aa3cc/src/menu.rs", "")
        open(git .. "//c3e5a926a1bf9d5939118e929dafec3aad1aa3cc", "", "git")
        open("diffview:///repo/.git/worktrees/wt2/409d5243624/src/lib.rs", "nowrite")
        open("diffview:///repo/.git/:0:/src/lib.rs", "nowrite")
        open("oil:///repo/src/", "acwrite")
        open("scratch://", "nofile", "notes")
        open("diffview://null", "nowrite")"#,
    );
    let (wins, _) = tabs_op(&gui);
    let tabs: Vec<(String, Option<String>)> = wins[0]
        .tabs
        .iter()
        .map(|t| (t.name.clone(), t.desc.clone()))
        .collect();
    let s = |n: &str, d: Option<&str>| (n.to_string(), d.map(str::to_string));
    assert_eq!(
        tabs,
        [
            s("Git", None),
            s("menu.rs", Some("index")),
            s("menu.rs", Some("c3e5a92")),
            s("c3e5a92", None),
            s("lib.rs", Some("409d524")),
            s("lib.rs", Some("index")),
            s("src", None),
            s("notes", None),
        ]
    );
    // The full name stays in the tooltip.
    assert_eq!(
        wins[0].tabs[1].tooltip.as_deref(),
        Some("fugitive:///repo/.git//0/src/menu.rs")
    );
}

#[test]
fn the_window_title_names_non_files_like_their_tabs() {
    let Some(gui) = start() else { return };
    // The label the state notification carries, for the current buffer.
    let label = |setup: &str| {
        gui.lua(setup);
        gui.lua(
            "return require('neovim_gpui.tabs').name(vim.api.nvim_get_current_buf(), \
             vim.api.nvim_get_current_win())",
        )
        .as_str()
        .unwrap()
        .to_string()
    };
    assert_eq!(
        label(
            r#"vim.cmd.enew() vim.bo.buftype = "nowrite"
            vim.api.nvim_buf_set_name(0, "fugitive:///repo/.git//")"#
        ),
        "Git"
    );
    assert_eq!(
        label(
            r#"vim.cmd.enew()
            vim.api.nvim_buf_set_name(0, "fugitive:///repo/.git//0/src/menu.rs")"#
        ),
        "menu.rs (index)"
    );
    assert_eq!(
        label(
            r#"vim.cmd.enew() vim.bo.buftype = "acwrite"
            vim.api.nvim_buf_set_name(0, "oil:///repo/src/")"#
        ),
        "src"
    );
    // diffview's file panel: the title its strip shows.
    assert_eq!(
        label(
            r#"vim.cmd("topleft vnew") vim.bo.buftype = "nofile"
            vim.bo.filetype = "DiffviewFiles"
            vim.api.nvim_buf_set_name(0, "diffview:///panels/0/DiffviewFilePanel")"#
        ),
        "Changed files"
    );
    assert_eq!(
        label(r#"vim.cmd("only") vim.cmd.enew() vim.fn.jobstart({ "sh" }, { term = true })"#),
        "sh"
    );
    // The quickfix list, as its strip titles it.
    assert_eq!(
        label(
            r#"vim.fn.setqflist({}, " ", { title = "References", items = {
              { filename = "a.rs", lnum = 1, text = "x" } } })
            vim.cmd("copen")"#
        ),
        "Quickfix list (References)"
    );
    // The file or folder on disk each stands for, if any.
    let path = |name: &str, buftype: &str| {
        gui.call_lua(
            "local bt, name = ... \
             local b \
             for _, x in ipairs(vim.api.nvim_list_bufs()) do \
               if vim.api.nvim_buf_get_name(x) == name then b = x end \
             end \
             if not b then \
               b = vim.api.nvim_create_buf(false, true) \
               vim.bo[b].buftype = bt \
               vim.api.nvim_buf_set_name(b, name) \
             end \
             return require('neovim_gpui.tabs').path(b)",
            vec![buftype.into(), name.into()],
        )
        .as_str()
        .map(str::to_string)
    };
    let some = |p: &str| Some(p.to_string());
    assert_eq!(
        path("oil:///repo/crates/app/", "acwrite"),
        some("/repo/crates/app")
    );
    assert_eq!(
        path("fugitive:///repo/.git//0/src/menu.rs", "nowrite"),
        some("/repo/src/menu.rs")
    );
    assert_eq!(path("fugitive:///repo/.git//", "nowrite"), None);
    assert_eq!(
        path("diffview:///repo/.git/409d5243624/src/lib.rs", "nowrite"),
        some("/repo/src/lib.rs")
    );
    assert_eq!(
        path(
            "diffview:///repo/.git/worktrees/wt2/409d5243624/src/lib.rs",
            "nowrite"
        ),
        None
    );
    assert_eq!(
        path("diffview:///panels/0/DiffviewFilePanel", "nofile"),
        None
    );
    assert_eq!(path("git://index/src/lib.rs", "nowrite"), None);
}

#[test]
fn terminal_tabs_are_named_after_their_command() {
    let Some(gui) = start() else { return };
    // A plain :terminal, one started the way toggleterm starts its own, and
    // one whose program set a title.
    gui.lua(
        r#"vim.cmd.enew()
        vim.fn.jobstart({ "sh" }, { term = true })
        vim.cmd.enew()
        vim.fn.jobstart("sh;#toggleterm#1", { term = true })
        vim.cmd.enew()
        vim.fn.jobstart({ "sh" }, { term = true })
        vim.b.term_title = "lazygit"
        -- Commands behind environment assignments and env.
        vim.cmd.enew()
        vim.fn.jobstart("FOO=1 sleep 60", { term = true })
        vim.cmd.enew()
        vim.fn.jobstart("env -i FOO=1 sleep 60", { term = true })"#,
    );
    let (wins, _) = tabs_op(&gui);
    let names: Vec<&str> = wins[0]
        .tabs
        .iter()
        .map(|t| t.name.as_str())
        .filter(|n| *n != "[No Name]")
        .collect();
    assert_eq!(names, ["sh", "sh #1", "lazygit", "sleep", "sleep"]);
}

#[test]
fn terminals_with_the_same_name_get_their_folder_or_pid() {
    let Some(gui) = start() else { return };
    // Two plain shells in the same folder, and a third elsewhere.
    let pids = gui.lua(
        r#"local pids = {}
        for _, cwd in ipairs({ ".", ".", "/tmp" }) do
          vim.cmd.enew()
          vim.fn.jobstart({ "sh" }, { term = true, cwd = cwd })
          pids[#pids + 1] = vim.b.terminal_job_pid
        end
        return pids"#,
    );
    let pid = |i: usize| format!("pid {}", pids[i].as_i64().unwrap());
    let (wins, _) = tabs_op(&gui);
    let tabs: Vec<(String, Option<String>)> = wins[0]
        .tabs
        .iter()
        .filter(|t| t.name == "sh")
        .map(|t| (t.name.clone(), t.desc.clone()))
        .collect();
    let s = |d: String| ("sh".to_string(), Some(d));
    assert_eq!(tabs, [s(pid(0)), s(pid(1)), s("/tmp".to_string())]);
}

#[test]
fn the_quickfix_and_location_lists_get_a_title_instead_of_tabs() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"vim.api.nvim_buf_set_lines(0, 0, -1, false, { "one", "two" })
        vim.fn.setqflist({}, " ", { title = "Results", items = {
          { bufnr = vim.api.nvim_get_current_buf(), lnum = 1, text = "one" } } })
        vim.cmd("copen")"#,
    );
    let (wins, _) = tabs_op(&gui);
    let qf = gui
        .lua("return vim.api.nvim_get_current_win()")
        .as_u64()
        .unwrap();
    let w = wins.iter().find(|w| w.win == qf).expect("no strip for it");
    assert!(w.tabs.is_empty());
    let title = w.title.as_ref().expect("no title");
    assert_eq!(title.name, "Quickfix list");
    assert_eq!(title.desc.as_deref(), Some("Results"));
    // The window with tabs has no title.
    assert!(wins.iter().all(|w| w.win == qf || w.title.is_none()));

    // A click on the title moves the cursor there, and nothing else.
    gui.lua("vim.cmd('wincmd p')");
    gui.lua(&format!("require('neovim_gpui')._tab('focus', 0, {qf})"));
    assert_eq!(
        gui.lua("return vim.api.nvim_get_current_win()").as_u64(),
        Some(qf)
    );

    gui.lua(
        r#"vim.cmd("cclose")
        vim.fn.setloclist(0, {}, " ", { title = "Mine", items = {
          { bufnr = vim.api.nvim_get_current_buf(), lnum = 2, text = "two" } } })
        vim.cmd("lopen")"#,
    );
    let (wins, _) = tabs_op(&gui);
    let ll = gui
        .lua("return vim.api.nvim_get_current_win()")
        .as_u64()
        .unwrap();
    let title = wins
        .iter()
        .find(|w| w.win == ll)
        .and_then(|w| w.title.clone())
        .expect("no title");
    assert_eq!(title.name, "Location list");
    assert_eq!(title.desc.as_deref(), Some("Mine"));
}

#[test]
fn side_panels_in_splits_get_a_title_instead_of_tabs() {
    let Some(gui) = start() else { return };
    let current = |gui: &Gui| {
        gui.lua("return vim.api.nvim_get_current_win()")
            .as_u64()
            .unwrap()
    };
    // A tree plugin's window: a scratch buffer, with a fixed width.
    gui.lua(
        r#"vim.cmd("topleft 30vnew")
        vim.bo.buftype = "nofile"
        vim.bo.filetype = "mytree"
        vim.wo.winfixwidth = true"#,
    );
    let tree = current(&gui);
    let (wins, _) = tabs_op(&gui);
    let w = wins
        .iter()
        .find(|w| w.win == tree)
        .expect("no strip for it");
    assert!(w.tabs.is_empty(), "{:?}", w.tabs);
    assert_eq!(w.title.as_ref().expect("no title").name, "mytree");

    // A known one by its filetype, with a readable name.
    gui.lua(r#"vim.bo.filetype = "NvimTree""#);
    gui.lua("vim.wo.winfixwidth = false");
    let (wins, _) = tabs_op(&gui);
    let w = wins.iter().find(|w| w.win == tree).unwrap();
    assert!(w.tabs.is_empty());
    assert_eq!(w.title.as_ref().unwrap().name, "Files");

    // A buffer can ask for a tab after all.
    gui.lua("vim.b.neovim_gpui_tabs = true; vim.cmd('doautocmd BufEnter')");
    let (wins, _) = tabs_op(&gui);
    let w = wins.iter().find(|w| w.win == tree).unwrap();
    assert_eq!(w.tabs.len(), 1);
    assert!(w.title.is_none());
}

#[test]
fn a_new_windows_empty_buffer_makes_way_for_the_first_file() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("nvim-gpui-blank-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["a.txt", "b.txt"] {
        std::fs::write(dir.join(f), "text\n").unwrap();
    }
    gui.lua(&format!(
        "vim.cmd.cd({:?}); vim.cmd.edit('a.txt'); vim.cmd.edit('b.txt')",
        dir.to_str().unwrap()
    ));
    tab_state(&gui);
    // An already loaded file, opened in a new tab page: just that file.
    gui.lua("vim.cmd('tabnew'); vim.cmd.edit('a.txt')");
    let s = tab_state(&gui);
    assert_eq!(s[0].2, ["a.txt"]);
    // The empty buffer is deleted, not just hidden.
    let blank = gui.lua(
        "return #vim.tbl_filter(function(b) return vim.api.nvim_buf_get_name(b) == '' \
         and vim.bo[b].buflisted end, vim.api.nvim_list_bufs())",
    );
    assert_eq!(blank, Value::from(0));
    // But an empty tab the user goes back to isn't dropped by picking
    // another tab that was already there.
    gui.lua("vim.cmd.edit('b.txt'); vim.cmd.enew(); vim.cmd.buffer('a.txt')");
    let s = tab_state(&gui);
    assert_eq!(s[0].2, ["a.txt", "b.txt", "[No Name]"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn layouts_are_named_after_the_file_they_show() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"vim.api.nvim_buf_set_name(0, "/repo/src/main.rs")
        vim.cmd("tabnew")
        vim.api.nvim_buf_set_name(0, "/repo/tests/main.rs")
        vim.cmd("tabnew")
        vim.api.nvim_buf_set_name(0, "fugitive:///repo/.git//")
        vim.bo.buftype = "nowrite"
        vim.cmd("tabnew")
        vim.api.nvim_buf_set_name(0, "diffview:///repo/.git/409d5243624/src/lib.rs")
        vim.bo.buftype = "nowrite"
        -- A side panel to its left, focused: the layout keeps the file's name.
        vim.cmd("topleft vnew")
        vim.bo.buftype = "nofile"
        vim.api.nvim_buf_set_name(0, "diffview:///panels/0/DiffviewFilePanel")
        -- The same revision of another lib.rs: told apart by folder.
        vim.cmd("tabnew")
        vim.api.nvim_buf_set_name(0, "diffview:///repo/.git/409d5243624/other/lib.rs")"#,
    );
    let (_, names) = tabs_op(&gui);
    let tabs = gui.lua("return vim.api.nvim_list_tabpages()");
    let names: Vec<String> = tabs
        .as_array()
        .unwrap()
        .iter()
        .map(|t| names[&t.as_i64().unwrap()].clone())
        .collect();
    assert_eq!(
        names,
        [
            "src/main.rs",
            "tests/main.rs",
            "Git",
            "src/lib.rs (409d524)",
            "other/lib.rs (409d524)"
        ]
    );
}

#[test]
fn shortcuts_from_outside_the_editor_run_only_mapped_keys() {
    let Some(gui) = start() else { return };
    gui.lua(
        "vim.g.hits = {} \
         vim.keymap.set({'n', 'i'}, '<D-M-b>', function() local h = vim.g.hits \
           table.insert(h, 'right') vim.g.hits = h end) \
         vim.keymap.set('n', '<C-S-k>', function() local h = vim.g.hits \
           table.insert(h, 'bottom') vim.g.hits = h end)",
    );
    let shortcut = |lhs: &str| {
        gui.call_lua(
            "return require('neovim_gpui')._shortcut(...)",
            vec![lhs.into()],
        )
    };
    // The GUI sends Meta before Cmd; Neovim treats both orders as one key.
    assert_eq!(shortcut("<M-D-b>"), Value::Boolean(true));
    assert_eq!(shortcut("<C-S-k>"), Value::Boolean(true));
    // Unmapped: nothing is typed, even in Insert mode.
    gui.lua("vim.cmd.startinsert()");
    let deadline = Instant::now() + Duration::from_secs(5);
    while gui.lua("return vim.api.nvim_get_mode().mode") != Value::from("i") {
        assert!(Instant::now() < deadline, "not in insert mode");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(shortcut("<D-x>"), Value::Boolean(false));
    assert_eq!(shortcut("<C-S-k>"), Value::Boolean(false));
    assert_eq!(shortcut("<D-M-b>"), Value::Boolean(true));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let hits = gui.lua("return table.concat(vim.g.hits, ',')");
        if hits == Value::from("right,bottom,right") {
            break;
        }
        assert!(Instant::now() < deadline, "hits: {hits}");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(gui.lua("return vim.fn.getline(1)"), Value::from(""));
}

#[test]
fn open_folder_asks_the_gui_or_opens_the_folder_given() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("gpui-open-folder-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub dir")).unwrap();
    let dir = dir.canonicalize().unwrap();
    let new_window = |ops: &[Op]| {
        ops.iter().find_map(|op| match op {
            Op::NewWindow { cwd, reuse: true } => Some(cwd.clone()),
            _ => None,
        })
    };

    // No folder: the GUI shows its picker.
    block_on(gui.nvim.command("Gpui folder")).expect("folder");
    gui.ops_until(|ops| ops.contains(&Op::OpenFolder));

    // A folder, with a space in it: a window there.
    let sub = dir.join("sub dir");
    block_on(gui.nvim.command(&format!("Gpui folder {}", sub.display()))).expect("folder");
    let ops = gui.ops_until(|ops| new_window(ops).is_some()).concat();
    assert_eq!(new_window(&ops), Some(Some(sub.display().to_string())));

    // Not a folder: nothing opens.
    gui.call(
        "open_folder",
        vec![dir.join("nope").display().to_string().into()],
    );
    assert_eq!(new_window(&gui.ops_for(300)), None);

    // Completion offers folders.
    gui.lua(&format!("vim.fn.chdir('{}')", dir.display()));
    let completions = gui.lua("return vim.fn.getcompletion('Gpui folder su', 'cmdline')");
    assert_eq!(completions, Value::Array(vec!["sub dir/".into()]));

    // No picker on this system: Neovim's own prompt asks for the path, so
    // Tab completes folders (#306). It starts at the current folder.
    // Scheduled: the prompt waits for keys, and so would this call.
    gui.lua("vim.schedule(function() require('neovim_gpui')._open_folder_failed('no portal') end)");
    // The editor gets the keyboard before the prompt waits for it, in case
    // a panel had it.
    gui.ops_until(|ops| ops.iter().any(|op| matches!(op, Op::FocusEditor)));
    wait_for_prompt(&gui);
    // The prompt ends with ": ", or it runs into the default on the
    // command line.
    assert_eq!(
        gui.lua("return vim.fn.getcmdprompt()"),
        Value::from("Open folder: ")
    );
    block_on(gui.nvim.input("su<Tab><CR>")).expect("input");
    let ops = gui.ops_until(|ops| new_window(ops).is_some()).concat();
    assert!(!ops.iter().any(|op| matches!(op, Op::Picker(_))));
    assert_eq!(new_window(&ops), Some(Some(sub.display().to_string())));
    std::fs::remove_dir_all(&dir).ok();
}

/// vim.ui.input() with completion is Neovim's own prompt, where Tab
/// completes (#306); without, it's the quick pick. Save as, when closing
/// the tab of an unnamed buffer, completes files.
#[test]
fn ui_input_with_completion_is_neovims_own_prompt() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("gpui-input-completion-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("notes")).unwrap();
    let dir = dir.canonicalize().unwrap();
    gui.lua(&format!("vim.fn.chdir('{}')", dir.display()));

    // Scheduled: the prompt waits for keys, and so would this call.
    gui.lua(
        "vim.schedule(function() vim.ui.input({ prompt = 'Path: ', completion = 'file' }, function(s) vim.g.answer = s end) end)",
    );
    wait_for_prompt(&gui);
    block_on(gui.nvim.input("no<Tab>a.txt<CR>")).expect("input");
    let deadline = Instant::now() + Duration::from_secs(5);
    while gui.lua("return vim.g.answer") != Value::from("notes/a.txt") {
        assert!(
            Instant::now() < deadline,
            "answer: {}",
            gui.lua("return vim.g.answer")
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // Without completion: the quick pick, as before.
    gui.lua("vim.ui.input({ prompt = 'Name: ' }, function(s) vim.g.answer = s end)");
    let spec = next_picker(&gui);
    assert!(spec.input);
    gui.call("_picked", vec![spec.id.into(), "x".into()]);
    assert_eq!(gui.lua("return vim.g.answer"), Value::from("x"));

    // Save as: Save in the dialog, then a file name completed with Tab.
    gui.lua("vim.cmd('enew') vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'hello' })");
    gui.lua("require('neovim_gpui.tabs').close()");
    wait_for_prompt(&gui);
    block_on(gui.nvim.input("S")).expect("save");
    let deadline = Instant::now() + Duration::from_secs(5);
    while gui.lua("return vim.fn.getcmdprompt()") != Value::from("Save as: ") {
        assert!(Instant::now() < deadline, "no Save as prompt");
        std::thread::sleep(Duration::from_millis(10));
    }
    block_on(gui.nvim.input("no<Tab>b.txt<CR>")).expect("name");
    let saved = dir.join("notes/b.txt");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !saved.exists() {
        assert!(Instant::now() < deadline, "not saved");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Wait until Neovim asks for something (a prompt from a scheduled
/// callback): keys sent before then would run as Normal mode commands.
fn wait_for_prompt(gui: &Gui) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while gui.lua("return vim.api.nvim_get_mode().mode") == Value::from("n") {
        assert!(Instant::now() < deadline, "no prompt");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The quick pick a batch of ops showed, once one has.
fn next_picker(gui: &Gui) -> gui_model::protocol::PickerSpec {
    let mut spec = None;
    gui.ops_until(|ops| {
        spec = ops.iter().find_map(|op| match op {
            Op::Picker(p) => Some(p.clone()),
            _ => None,
        });
        spec.is_some()
    });
    spec.unwrap()
}

#[test]
fn the_project_item_lists_recent_folders() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("gpui-recent-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("alpha")).unwrap();
    std::fs::create_dir_all(dir.join("beta")).unwrap();
    let dir = dir.canonicalize().unwrap();
    let (alpha, beta) = (dir.join("alpha"), dir.join("beta"));

    // Nothing recent: straight to the system's folder picker.
    gui.lua("require('neovim_gpui').open_recent()");
    gui.ops_until(|ops| ops.contains(&Op::OpenFolder));

    // The folder this window is in isn't offered; "Open Folder…" comes
    // first, then the others by name with their path.
    gui.lua(&format!("vim.fn.chdir('{}')", alpha.display()));
    gui.call(
        "_recent_folders",
        vec![Value::Array(vec![
            alpha.display().to_string().into(),
            beta.display().to_string().into(),
        ])],
    );
    assert_eq!(
        gui.lua("return #require('neovim_gpui').recent_folders()"),
        Value::from(2)
    );
    gui.lua("require('neovim_gpui').open_recent()");
    let spec = next_picker(&gui);
    assert_eq!(
        spec.items,
        vec!["Open Folder\u{2026}".to_string(), "beta".into()]
    );
    assert_eq!(spec.details[1], beta.display().to_string());
    assert_eq!(spec.icons, vec!["folder-open".to_string(), "folder".into()]);
    // "Open Folder…" shows whatever is typed, and can't be removed; Ctrl+Enter
    // opens a folder in a new window.
    assert_eq!(spec.pinned, vec![true, false]);
    assert_eq!(spec.removable, vec![false, true]);
    assert_eq!(spec.alt.as_deref(), Some("new window"));

    // Picking one moves this window there (or brings the window already
    // there to the front).
    gui.call("_picked", vec![spec.id.into(), 2.into()]);
    let ops = gui
        .ops_until(|ops| ops.iter().any(|o| matches!(o, Op::SwitchFolder { .. })))
        .concat();
    assert!(ops.contains(&Op::SwitchFolder {
        cwd: beta.display().to_string(),
        confirmed: false,
    }));

    // Ctrl+Enter opens it in a new window.
    gui.lua("require('neovim_gpui').open_recent()");
    let spec = next_picker(&gui);
    gui.call("_picked", vec![spec.id.into(), 2.into(), true.into()]);
    let ops = gui
        .ops_until(|ops| ops.iter().any(|o| matches!(o, Op::NewWindow { .. })))
        .concat();
    assert!(ops.contains(&Op::NewWindow {
        cwd: Some(beta.display().to_string()),
        reuse: true
    }));

    // "Open Folder…" shows the system's picker.
    gui.lua("require('neovim_gpui').open_recent()");
    let spec = next_picker(&gui);
    gui.call("_picked", vec![spec.id.into(), 1.into()]);
    gui.ops_until(|ops| ops.contains(&Op::OpenFolder));

    // A row's × takes the folder off the list, in every window.
    gui.lua("require('neovim_gpui').open_recent()");
    let spec = next_picker(&gui);
    gui.call("_picker_removed", vec![spec.id.into(), 2.into()]);
    gui.ops_until(|ops| ops.contains(&Op::ForgetRecentFolder(beta.display().to_string())));
    assert_eq!(
        gui.lua("return #require('neovim_gpui').recent_folders()"),
        Value::from(1)
    );
    gui.call("_picked", vec![spec.id.into(), Value::Nil]);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn switching_folders_asks_about_unsaved_changes() {
    let Some(gui) = start() else { return };
    let dir = temp_dir().join(format!("gpui-switch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let to = dir.display().to_string();
    let confirmed = |gui: &Gui| {
        gui.ops_until(|ops| {
            ops.contains(&Op::SwitchFolder {
                cwd: to.clone(),
                confirmed: true,
            })
        })
    };

    // Nothing unsaved: straight there.
    gui.call("_switch_folder", vec![to.clone().into()]);
    confirmed(&gui);

    // Unsaved changes: save, discard, a new window instead, or cancel.
    gui.lua("vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'changed' })");
    gui.call("_switch_folder", vec![to.clone().into()]);
    let spec = next_picker(&gui);
    assert_eq!(
        spec.items,
        vec![
            "Save all and switch".to_string(),
            "Discard and switch".into(),
            "Open in new window".into(),
            "Cancel".into(),
        ]
    );
    gui.call("_picked", vec![spec.id.into(), 3.into()]);
    gui.ops_until(|ops| {
        ops.contains(&Op::NewWindow {
            cwd: Some(to.clone()),
            reuse: true,
        })
    });

    gui.call("_switch_folder", vec![to.clone().into()]);
    let spec = next_picker(&gui);
    gui.call("_picked", vec![spec.id.into(), 2.into()]);
    confirmed(&gui);

    // An unnamed buffer can't be saved: no switching.
    gui.call("_switch_folder", vec![to.clone().into()]);
    let spec = next_picker(&gui);
    gui.call("_picked", vec![spec.id.into(), 1.into()]);
    let ops = gui.ops_for(300);
    assert!(!ops.iter().any(|o| matches!(o, Op::SwitchFolder { .. })));

    // A file is saved, then the window moves.
    let file = dir.join("a.txt");
    gui.lua(&format!("vim.cmd.write('{}')", file.display()));
    gui.lua("vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'again' })");
    gui.call("_switch_folder", vec![to.clone().into()]);
    let spec = next_picker(&gui);
    gui.call("_picked", vec![spec.id.into(), 1.into()]);
    confirmed(&gui);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "again\n");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn same_named_folders_get_their_parents() {
    let Some(gui) = start() else { return };
    let labels = gui.lua(
        "return require('neovim_gpui')._folder_labels({ \
           '/w/projects/app', '/w/tropicbird/x/app', '/w/other/x/app', '/w/solo', '/app' })",
    );
    let labels: Vec<String> = labels
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        labels,
        vec![
            "app \u{2014} projects",
            "app \u{2014} tropicbird/x",
            "app \u{2014} other/x",
            "solo",
            "app \u{2014} /",
        ]
    );
}

/// `check_opts`, `g:neovim_gpui` and the bundled plugins' `setup()` warn
/// about mistakes (#125).
#[test]
fn option_mistakes_warn_once() {
    run_spec("crates/nvim-ui/tests/lua/options_spec.lua");
}

#[test]
fn a_restored_session_is_scaled_in_proportion() {
    run_spec("crates/nvim-ui/tests/lua/proportions_spec.lua");
}

/// The `PopUp` menu's entries, as the GUI lists those past Neovim's menu
/// grid: enabled for the mode, and sent after the config's own
/// `MenuPopup` handlers (#253).
#[test]
fn the_popup_menu_entries_follow_the_menu_neovim_shows() {
    run_spec("crates/nvim-ui/tests/lua/popup_menu_spec.lua");
}

/// Messages say where they come from: `gui.message` and `gpui.message`
/// (#128).
#[test]
fn messages_say_where_they_come_from() {
    run_spec("crates/nvim-ui/tests/lua/message_spec.lua");
}

/// Every message from the app's Lua and the bundled plugins goes through
/// the helper, which prefixes its source: no bare `vim.notify` outside it.
#[test]
fn no_bare_vim_notify_in_the_lua_sources() {
    fn lua_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                lua_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "lua") {
                out.push(path);
            }
        }
    }
    let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let mut files = Vec::new();
    lua_files(
        &root.join("crates/nvim-ui/runtime/lua/neovim_gpui"),
        &mut files,
    );
    lua_files(&root.join("lua/gpui"), &mut files);
    assert!(files.len() > 20, "{files:?}");
    let helpers = [
        "crates/nvim-ui/runtime/lua/neovim_gpui/message.lua",
        "lua/gpui/message.lua",
    ];
    let mut bare = Vec::new();
    for file in &files {
        let rel = file
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if helpers.contains(&rel.as_str()) {
            continue;
        }
        for (i, line) in std::fs::read_to_string(file).unwrap().lines().enumerate() {
            let code = line.split("--").next().unwrap();
            // A call, or the function passed on (pcall(vim.notify, ...)).
            if code.contains("vim.notify(") || code.contains("vim.notify,") {
                bare.push(format!("{rel}:{}: {}", i + 1, line.trim()));
            }
        }
    }
    assert!(
        bare.is_empty(),
        "use require(\"neovim_gpui\").message or require(\"gpui.message\"):\n{}",
        bare.join("\n")
    );
}

#[test]
fn progress_messages_show_in_the_status_bar() {
    run_spec("crates/nvim-ui/tests/lua/progress_spec.lua");
}

#[test]
fn the_output_queue_cuts_and_takes_pieces() {
    run_spec("crates/nvim-ui/tests/lua/outq_spec.lua");
}

#[test]
fn a_line_buffer_hands_over_whole_lines() {
    run_spec("crates/nvim-ui/tests/lua/linebuf_spec.lua");
}

#[test]
fn strip_ansi_takes_out_terminal_escapes() {
    run_spec("crates/nvim-ui/tests/lua/strip_ansi_spec.lua");
}

#[test]
fn a_jobs_process_tree_is_signalled_whole() {
    run_spec("crates/nvim-ui/tests/lua/proctree_spec.lua");
}

#[test]
fn floats_and_external_windows_are_not_normal_windows() {
    run_spec("crates/nvim-ui/tests/lua/win_spec.lua");
}

#[test]
fn plugins_run_commands_safely() {
    run_spec("crates/nvim-ui/tests/lua/process_spec.lua");
}

#[test]
fn a_busy_buffer_tab_says_so() {
    let Some(gui) = start() else { return };
    gui.lua("vim.cmd.edit('a.txt'); vim.bo.busy = 1");
    let (wins, _) = tabs_op(&gui);
    assert!(wins[0].tabs[0].busy, "busy not sent");
    gui.lua("vim.bo.busy = 0");
    let (wins, _) = tabs_op(&gui);
    assert!(!wins[0].tabs[0].busy, "still busy");
}

/// The latest layout op.
fn layout_of(ops: &[Op]) -> Option<&gui_model::layout::Composition> {
    ops.iter().rev().find_map(|op| match op {
        Op::Layout(c) => Some(c),
        _ => None,
    })
}

#[test]
fn a_layout_table_names_widgets_by_id_or_by_reference() {
    use gui_model::layout::{Align, Side};
    let Some(gui) = start() else { return };
    gui.lua(
        r#"
        local gui = require("neovim_gpui")
        local files = gui.widget({ id = "files", title = "Files" })
        local branch = gui.status_item({ id = "branch" })
        gui.layout({
          left = { files, nil, "git" },
          right = { "files" },
          status = { left = { "mode" }, right = { branch, "ruler" } },
          titlebar = { center = { "title" } },
        })
        "#,
    );
    let ops = gui.ops_until(|ops| layout_of(ops).is_some()).concat();
    let c = layout_of(&ops).unwrap();
    assert_eq!(c.name, "");
    assert_eq!(c.docks[0], ["files", "git"]);
    assert_eq!(c.docks[1], ["files"]);
    assert!(c.docks[2].is_empty());
    let status = |a: Align| c.status[Align::ALL.iter().position(|&x| x == a).unwrap()].clone();
    assert_eq!(status(Align::Left), ["mode"]);
    assert_eq!(status(Align::Right), ["branch", "ruler"]);
    assert_eq!(status(Align::TopCenter), ["title"]);
    let _ = Side::Left;

    // A mistake in a table is reported in a notice, as for a module (#307).
    for (bad, says) in [
        ("{ top = {} }", "unknown key"),
        (
            "{ status = { middle = {} } }",
            "zones are left, center and right",
        ),
        ("{ left = { 42 } }", "entries are ids or widgets"),
        (
            "{ status = { left = { require('neovim_gpui').get_widget('files') } } }",
            "is a widget",
        ),
    ] {
        gui.lua(&format!("require('neovim_gpui').layout({bad})"));
        let ops = gui
            .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Notify(_))))
            .concat();
        assert!(layout_of(&ops).is_none(), "{bad} should fail");
        let Some(Op::Notify(notice)) = ops.iter().find(|op| matches!(op, Op::Notify(_))) else {
            unreachable!()
        };
        assert!(notice.text.contains(says), "{bad}: {}", notice.text);
    }
}

#[test]
fn an_unlisted_widget_cannot_show_and_says_so_once() {
    let Some(gui) = start() else { return };
    gui.lua(
        r#"
        local gui = require("neovim_gpui")
        _G.w = gui.widget({ id = "stray", title = "Stray" })
        _G.v = gui.widget({ id = "placed", title = "Placed" })
        _G.warnings = {}
        vim.notify = function(msg, level) table.insert(warnings, msg) end
        gui.layout({ bottom = { "placed" } })
        w:show(); w:focus(); v:show()
        "#,
    );
    let ops = gui
        .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Show(_))))
        .concat();
    assert!(
        !ops.iter()
            .any(|op| matches!(op, Op::Show(id) | Op::Focus { id, .. } if id == "stray")),
        "{ops:#?}"
    );
    assert!(
        ops.iter()
            .any(|op| matches!(op, Op::Show(id) if id == "placed"))
    );
    let warnings = gui.lua("return warnings");
    let Value::Array(warnings) = warnings else {
        panic!()
    };
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0]
            .as_str()
            .unwrap()
            .contains("\"stray\" isn't in your layout")
    );
}

#[test]
fn a_layout_module_reloads_when_saved_and_keeps_the_last_good_one() {
    let dir = temp_dir().join(format!("nvim-gpui-layout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let lua_dir = dir.join("nvim/lua/me");
    std::fs::create_dir_all(&lua_dir).unwrap();
    let layout = lua_dir.join("layout.lua");
    let widget = lua_dir.join("panel.lua");
    std::fs::write(
        &widget,
        r#"return { id = "panel-one", loads = (package.loaded["me.counter"] or 0) }"#,
    )
    .unwrap();
    std::fs::write(
        &layout,
        r#"return { left = { "files", require("me.panel") } }"#,
    )
    .unwrap();
    let Some(gui) = start_with(vec![("XDG_CONFIG_HOME".into(), dir.clone().into())]) else {
        return;
    };
    gui.lua(&format!(
        "vim.opt.rtp:prepend({:?}) require('neovim_gpui').layout('me.layout')",
        dir.join("nvim").to_str().unwrap()
    ));
    let ops = gui.ops_until(|ops| layout_of(ops).is_some()).concat();
    let c = layout_of(&ops).unwrap();
    assert_eq!(c.name, "me.layout");
    assert_eq!(c.docks[0], ["files", "panel-one"]);
    assert_eq!(
        gui.lua("return require('neovim_gpui').layout_module()"),
        Value::from("me.layout")
    );

    // Saved by renaming a new file over it, as many editors do.
    std::fs::write(
        lua_dir.join("layout.lua.tmp"),
        r#"return { right = { "files" } }"#,
    )
    .unwrap();
    std::fs::rename(lua_dir.join("layout.lua.tmp"), &layout).unwrap();
    let ops = gui.ops_until(|ops| layout_of(ops).is_some()).concat();
    let c = layout_of(&ops).unwrap();
    assert!(c.docks[0].is_empty());
    assert_eq!(c.docks[1], ["files"]);

    // A module of the user's own that the layout requires reloads too.
    std::fs::write(&layout, r#"return { left = { require("me.panel") } }"#).unwrap();
    gui.ops_until(|ops| layout_of(ops).is_some_and(|c| c.docks[0] == ["panel-one"]));
    std::fs::write(&widget, r#"return { id = "panel-two" }"#).unwrap();
    let ops = gui.ops_until(|ops| layout_of(ops).is_some()).concat();
    assert_eq!(layout_of(&ops).unwrap().docks[0], ["panel-two"]);

    // A mistake: the last good layout stays, and a notice says where.
    std::fs::write(&layout, "return { left = { \n oops( } }").unwrap();
    let ops = gui
        .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Notify(_))))
        .concat();
    assert!(layout_of(&ops).is_none());
    let Some(Op::Notify(notice)) = ops.iter().find(|op| matches!(op, Op::Notify(_))) else {
        unreachable!()
    };
    assert!(notice.text.contains("layout.lua:2"), "{}", notice.text);
    assert_eq!(
        notice.actions.len(),
        1,
        "a button to the line: {}",
        notice.text
    );
    std::fs::write(&layout, r#"return { top = {} }"#).unwrap();
    let ops = gui
        .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Notify(_))))
        .concat();
    let Some(Op::Notify(notice)) = ops.iter().rev().find(|op| matches!(op, Op::Notify(_))) else {
        unreachable!()
    };
    assert!(
        notice.text.contains("unknown key \"top\""),
        "{}",
        notice.text
    );

    // Fixed: it applies, and the error notice goes.
    std::fs::write(&layout, r#"return { bottom = { "files" } }"#).unwrap();
    let ops = gui.ops_until(|ops| layout_of(ops).is_some()).concat();
    assert_eq!(layout_of(&ops).unwrap().docks[2], ["files"]);
    assert!(ops.iter().any(|op| matches!(op, Op::Unnotify(_))));

    // Switching to a table stops watching the module.
    gui.lua("require('neovim_gpui').layout({ left = { 'x' } })");
    gui.ops_until(|ops| layout_of(ops).is_some());
    std::fs::write(&layout, r#"return { right = { "files" } }"#).unwrap();
    let late = gui.ops_for(400);
    assert!(layout_of(&late).is_none(), "{late:#?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The temp folder with symlinks resolved, as Neovim reports paths in it
/// (on macOS it's under /var, a link to /private/var).
fn temp_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir();
    dir.canonicalize().unwrap_or(dir)
}

/// `:checkhealth neovim_gpui` suggests the id a layout meant: module names
/// have underscores, widget ids hyphens (#125).
#[test]
fn health_suggests_the_widget_id_a_layout_meant() {
    let Some(gui) = start() else { return };
    gui.lua(
        "require('neovim_gpui').layout({ left = { 'file_tree', 'nothing-like-it' }, \
         titlebar = { left = { 'tabpages' } } })",
    );
    gui.lua("vim.cmd('checkhealth neovim_gpui')");
    let text = gui.lua("return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\\n')");
    let text = text.as_str().unwrap();
    assert!(
        text.contains(
            "Waiting for these widgets the layout lists (fine if they load lazily): \
             file_tree (did you mean file-tree?), nothing-like-it."
        ),
        "{text}"
    );
    // Waiting isn't a mistake.
    let layout = text.split("Layout ~").nth(1).unwrap();
    let layout = layout.split("Font ~").next().unwrap();
    assert!(!layout.contains("WARNING"), "{text}");
}

/// A mistake in a layout table keeps the last good layout and says what in a
/// notice, as for a module, rather than throwing and stopping the rest of
/// init.lua (#307).
#[test]
fn a_mistake_in_a_layout_table_is_reported_not_thrown() {
    let Some(gui) = start() else { return };
    gui.lua("require('neovim_gpui').layout({ left = { 'files' } })");
    gui.ops_until(|ops| layout_of(ops).is_some());
    let ran = gui.lua(
        "require('neovim_gpui').layout({ statusbar = { left = { 'mode' } } }) \
         return 'the rest of init.lua'",
    );
    assert_eq!(ran, Value::from("the rest of init.lua"));
    let ops = gui
        .ops_until(|ops| ops.iter().any(|op| matches!(op, Op::Notify(_))))
        .concat();
    assert!(layout_of(&ops).is_none(), "{ops:#?}");
    let Some(Op::Notify(notice)) = ops.iter().find(|op| matches!(op, Op::Notify(_))) else {
        unreachable!()
    };
    assert!(
        notice.text.contains("unknown key \"statusbar\""),
        "{}",
        notice.text
    );
    // Fixed, it applies and the notice goes.
    gui.lua("require('neovim_gpui').layout({ bottom = { 'files' } })");
    let ops = gui.ops_until(|ops| layout_of(ops).is_some()).concat();
    assert_eq!(layout_of(&ops).unwrap().docks[2], ["files"]);
    assert!(ops.iter().any(|op| matches!(op, Op::Unnotify(_))));
}

/// A status or title bar id that's a near miss of a known item warns, and
/// `:checkhealth neovim_gpui` flags it; an id a plugin may make later only
/// waits (#305).
#[test]
fn a_mistyped_bar_item_warns_and_health_flags_it() {
    let Some(gui) = start() else { return };
    let warnings = gui.lua(
        "_G.warnings = {} \
         vim.notify = function(msg, level) \
           if level == vim.log.levels.WARN then table.insert(warnings, msg) end \
         end \
         require('neovim_gpui').status_item({ id = 'mine' }) \
         require('neovim_gpui').layout({ \
           status = { left = { 'Mode', 'branch_picker', 'mine', 'later' } }, \
           titlebar = { left = { 'tabpages', 'tittle' }, right = { 'problems' } } }) \
         return warnings",
    );
    let Value::Array(warnings) = warnings else {
        panic!("{warnings:?}")
    };
    let warnings: Vec<&str> = warnings.iter().map(|w| w.as_str().unwrap()).collect();
    assert_eq!(
        warnings,
        [
            "neovim-gpui: layout: no status item \"Mode\". Did you mean \"mode\"?",
            "neovim-gpui: layout: no status item \"branch_picker\". Did you mean \"branch-picker\"?",
            "neovim-gpui: layout: no status item \"tittle\". Did you mean \"title\"?",
        ]
    );
    gui.lua("vim.cmd('checkhealth neovim_gpui')");
    let text = gui.lua("return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\\n')");
    let text = text.as_str().unwrap();
    let line = text
        .lines()
        .find(|l| l.contains("No such status items"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("WARNING"), "{line}");
    assert!(
        line.contains(
            "Mode (did you mean mode?), branch_picker (did you mean branch-picker?), \
             tittle (did you mean title?)."
        ),
        "{line}"
    );
    // A bundled plugin's item not set up yet, or one of the user's own to
    // come, only waits.
    assert!(
        text.contains(
            "Waiting for these status items the bars list (fine if a plugin makes them later): \
             later, problems."
        ),
        "{text}"
    );
}

/// `:checkhealth neovim_gpui` reports a layout table `layout()` rejected,
/// and which layout is in use instead, until one applies (#329).
#[test]
fn health_reports_a_rejected_layout() {
    let Some(gui) = start() else { return };
    let health = |set: &str| {
        let text = gui.lua(&format!(
            "pcall(vim.cmd, 'bwipeout') {set} \
             vim.cmd('checkhealth neovim_gpui') \
             return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\\n')"
        ));
        let text = text.as_str().unwrap().to_string();
        let layout = text
            .split("Layout ~")
            .nth(1)
            .unwrap_or_else(|| panic!("{text}"));
        layout.split(" ~\n").next().unwrap().to_string()
    };
    let bad = "require('neovim_gpui').layout({ left = 'file-tree', bottom = { 'terminal' } })";
    let text = health(bad);
    let line = text
        .lines()
        .find(|l| l.contains("The layout was rejected"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("ERROR"), "{line}");
    assert!(
        line.contains(r#"left should be a list, not "file-tree""#),
        "{line}"
    );
    assert!(text.contains("The built-in default is in use"), "{text}");
    assert!(!text.contains("No layout"), "{text}");

    // One that applies clears it.
    let text = health("require('neovim_gpui').layout({ bottom = { 'files' } })");
    assert!(!text.contains("rejected"), "{text}");
    assert!(text.contains("Layout set from a table."), "{text}");

    // Rejected after one applied: that one stays in use.
    let text = health(bad);
    assert!(text.contains("The layout was rejected"), "{text}");
    assert!(
        text.contains("The last layout that worked is in use"),
        "{text}"
    );
}

/// `:checkhealth neovim_gpui` warns when buffer tabs take the tabline and
/// the layout lists no `tabpages` item, so tab pages can't show (#86).
#[test]
fn health_warns_when_a_layout_hides_tab_pages() {
    let Some(gui) = start() else { return };
    let warning = "Tab pages won't show: buffer tabs are on and your layout has no tabpages item.";
    let health = |config: &str, layout: Option<&str>| {
        let set = layout.map_or(String::new(), |l| {
            format!("require('neovim_gpui').layout({l})")
        });
        let text = gui.lua(&format!(
            "pcall(vim.cmd, 'bwipeout') vim.g.neovim_gpui = {config} {set} \
             vim.cmd('checkhealth neovim_gpui') \
             return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\\n')"
        ));
        text.as_str().unwrap().to_string()
    };
    // The built-in default lists tabpages.
    let text = health("nil", None);
    assert!(!text.contains(warning), "{text}");

    // A layout of one's own without it hides them: a warning once there's
    // a second tab page, which :tabnew made. Each shows text, so neither
    // the helper's :bwipeout nor :checkhealth wiping its last report
    // closes it.
    let hiding = "{ left = { 'files' }, status = { left = { 'mode' } } }";
    gui.lua(
        "vim.cmd('enew') vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'one' }) \
         vim.cmd('tabnew') vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'two' })",
    );
    let text = health("nil", Some(hiding));
    let line = text
        .lines()
        .find(|l| l.contains(warning))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("WARNING"), "{line}");
    assert!(
        text.contains(r#"Add "tabpages" to a titlebar or status zone"#),
        "{text}"
    );
    assert!(text.contains("set tabs = false"), "{text}");
    // Under Layout.
    let layout = text.split("Layout ~").nth(1).unwrap();
    let layout = layout.split("Font ~").next().unwrap();
    assert!(layout.contains(warning), "{text}");

    // With one tab page, only a note, with the same advice. The tab
    // :checkhealth opens its report in (when the buffer isn't empty)
    // doesn't count.
    gui.lua("vim.cmd('tabonly | enew') vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'text' })");
    let text = health("nil", Some(hiding));
    assert_eq!(
        gui.lua("return #vim.api.nvim_list_tabpages()"),
        Value::from(2)
    );
    let line = text
        .lines()
        .find(|l| l.contains(warning))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(!line.contains("WARNING"), "{line}");
    assert!(
        line.contains(r#"Add "tabpages" to a titlebar or status zone"#),
        "{line}"
    );
    gui.lua("vim.cmd('tabonly')");

    // Buffer tabs off: Neovim's tabline shows them.
    let text = health("{ tabs = false }", Some("{ left = { 'files' } }"));
    assert!(!text.contains(warning), "{text}");
    // ext_tabline off: Neovim draws its own tabline.
    let text = health("{ ext_tabline = false }", Some("{ left = { 'files' } }"));
    assert!(!text.contains(warning), "{text}");

    // tabpages in any zone of either bar.
    for zone in [
        "titlebar = { left = { 'tabpages' } }",
        "titlebar = { center = { 'title', 'tabpages' } }",
        "titlebar = { right = { 'tabpages' } }",
        "status = { left = { 'tabpages' } }",
        "status = { center = { 'tabpages' } }",
        "status = { right = { 'mode', 'tabpages' } }",
    ] {
        let text = health("nil", Some(&format!("{{ left = {{ 'files' }}, {zone} }}")));
        assert!(!text.contains(warning), "{zone}: {text}");
    }
}

/// A dock's own message (`n` with no match) says which panel it's from,
/// or the app when the panel has no title.
#[test]
fn app_messages_name_the_panel() {
    let Some(gui) = start() else { return };
    let got = gui.lua(
        r#"
        local gui = require("neovim_gpui")
        local got = {}
        vim.notify = function(msg, level, opts)
          table.insert(got, { msg, level, opts.title })
        end
        gui._message("Problems", "No match: foo")
        gui._message(nil, "No match: bar")
        return got
        "#,
    );
    let warn = 3; // vim.log.levels.WARN
    let row = |msg: &str, title: &str| Value::Array(vec![msg.into(), warn.into(), title.into()]);
    assert_eq!(
        got,
        Value::Array(vec![
            row("Problems: No match: foo", "Problems"),
            row("neovim-gpui: No match: bar", "neovim-gpui"),
        ])
    );
}
