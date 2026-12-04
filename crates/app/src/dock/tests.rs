//! The dock's modes against the bundled panels in a real `nvim --embed`:
//! keys go through GPUI as they do from the keyboard, and the panels'
//! trees and handlers are their own. Skipped when there's no `nvim`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use futures::executor::block_on;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyWindowHandle, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext,
    WeakEntity, Window, div, px,
};
use gui_model::layout::Side;
use gui_model::protocol::{Element, spans_text};
use nvim_ui::{Neovim, Notification, SpawnConfig, UiOptions};
use rmpv::Value;

use super::widget_of as widget_of_name;
use super::{DockEvent, DockView, PanelMode, Stop};
use crate::host::{Host, HostEvent};
use crate::textfield::TextField;

const REPO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// Stands in for the workspace: the dock beside an "editor" that takes the
/// keyboard on Esc in Normal mode, noting the dock's mode each time it
/// draws, as the status bar's mode item does. As in the workspace, a
/// closed dock isn't drawn.
struct Root {
    dock: Entity<DockView>,
    editor: FocusHandle,
    modes: Rc<RefCell<Vec<Option<PanelMode>>>>,
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.dock.read(cx).mode(window, cx);
        self.modes.borrow_mut().push(mode);
        let dock = self.dock.read(cx);
        let open = dock.host.read(cx).layout.visible(dock.side);
        div()
            .size_full()
            .flex()
            .child(div().track_focus(&self.editor).w(px(200.)).h_full())
            .when(open, |d| {
                d.child(div().w(px(400.)).h_full().child(self.dock.clone()))
            })
    }
}

struct Panels {
    nvim: Neovim,
    rx: async_channel::Receiver<Notification>,
    host: Entity<Host>,
    dock: Entity<DockView>,
    editor: FocusHandle,
    modes: Rc<RefCell<Vec<Option<PanelMode>>>>,
    cx: VisualTestContext,
    dir: PathBuf,
    side: Side,
}

impl Drop for Panels {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Neovim with Search, Outline, Registers and the Agent panel in the right
/// dock, in that order, and a window drawing that dock.
fn start(cx: &mut TestAppContext, name: &str) -> Option<Panels> {
    start_in(cx, name, Side::Right)
}

/// [`start`], with the panels in the dock on `side`.
fn start_in(cx: &mut TestAppContext, name: &str, side: Side) -> Option<Panels> {
    let config = SpawnConfig {
        args: ["--clean", "-n"].map(Into::into).to_vec(),
        ..Default::default()
    };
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
    let dir = std::env::temp_dir().join(format!("nvg-modes-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("notes.txt"), "foo bar\nfoo\n").unwrap();
    let code = format!(
        r#"vim.opt.rtp:append({REPO:?}); vim.cmd.cd({dir:?})
        require('gpui.search').setup()
        require('gpui.outline').setup()
        require('gpui.registers').setup()
        require('gpui.agent').setup({{
          agents = {{ Fake = {{ cmd = {{ vim.v.progpath, '-l', {fake:?} }} }} }},
          store = {store:?},
        }})
        require('neovim_gpui').layout({{ {side} = {{ 'search', 'outline', 'registers', 'agent' }} }})
        vim.fn.setreg('a', 'hello')
        vim.cmd.edit('notes.txt')"#,
        dir = dir.to_str().unwrap(),
        fake = format!("{REPO}/plugins/test/agent/fake_agent.lua"),
        store = dir.join("threads").to_str().unwrap(),
        side = side.name(),
    );
    block_on(nvim.exec_lua(&code, vec![])).expect("setup");

    let host = cx.new(|_| {
        let chrome = crate::theme::Chrome::from_ui(&nvim_ui::ui::UiState::new());
        Host::with_layout_file(WeakEntity::new_invalid(), chrome, None)
    });
    let modes = Rc::new(RefCell::new(Vec::new()));
    let window = cx.add_window({
        let (host, modes) = (host.clone(), modes.clone());
        move |window, cx| {
            let dock = cx.new(|cx| DockView::new(side, host.clone(), window, cx));
            cx.subscribe_in(
                &dock,
                window,
                |this: &mut Root, _, event, window, cx| match event {
                    DockEvent::FocusEditor | DockEvent::Cmdline => this.editor.focus(window, cx),
                },
            )
            .detach();
            // The workspace's part, as it hears the host (no frame drawn
            // in between): a plugin's widget:focus() reaches the dock,
            // gui.focus_editor() the editor, and the end of a command line
            // `:` opened the dock again.
            cx.subscribe_in(
                &host,
                window,
                |this: &mut Root, _, event: &HostEvent, window, cx| match event {
                    HostEvent::Focus(id, to) => this
                        .dock
                        .update(cx, |d, cx| d.take_focus(id, to.clone(), window, cx)),
                    HostEvent::FocusEditor => this.editor.focus(window, cx),
                    HostEvent::CmdlineDone { id, moved } => {
                        let in_editor = this.editor.is_focused(window);
                        this.dock
                            .update(cx, |d, cx| d.end_cmdline(id, *moved, in_editor, window, cx))
                    }
                    _ => {}
                },
            )
            .detach();
            Root {
                dock,
                editor: cx.focus_handle(),
                modes,
            }
        }
    });
    let any: AnyWindowHandle = window.into();
    let root = window.root(cx).unwrap();
    let (dock, editor) = cx.read(|cx| {
        let r = root.read(cx);
        (r.dock.clone(), r.editor.clone())
    });
    let mut p = Panels {
        nvim,
        rx,
        host,
        dock,
        editor,
        modes,
        cx: VisualTestContext::from_window(any, cx),
        dir,
        side,
    };
    // Start in the editor, with every panel drawn once.
    let editor = p.editor.clone();
    p.cx.update(|window, cx| editor.focus(window, cx));
    p.wait("the panels", |p| {
        p.cx.read(|cx| {
            let h = p.host.read(cx);
            ["search", "outline", "registers", "agent"]
                .iter()
                .all(|id| h.widgets.get(*id).is_some_and(|w| w.tree.is_some()))
        })
    });
    Some(p)
}

impl Panels {
    fn lua(&self, code: &str) -> Value {
        block_on(self.nvim.exec_lua(code, vec![])).expect(code)
    }

    /// One round: the window's calls into Lua, and Lua's ops into the
    /// window.
    fn pump(&mut self) {
        let host = self.host.clone();
        let calls = self
            .cx
            .read(|cx| std::mem::take(&mut *host.read(cx).test_calls.borrow_mut()));
        for (function, args) in calls {
            let mut all = vec![Value::from(function.as_str())];
            all.extend(args);
            block_on(self.nvim.exec_lua(
                "local f = ...; return require('neovim_gpui')[f](select(2, ...))",
                all,
            ))
            .unwrap_or_else(|e| panic!("{function}: {e:?}"));
        }
        while let Ok(n) = self.rx.try_recv() {
            if n.method == nvim_ui::UI_NOTIFICATION
                && let Some(Value::Array(raw)) = n.params.first()
            {
                let raw = raw.clone();
                self.cx
                    .update(|_, cx| host.update(cx, |h, cx| h.apply_ops(&raw, cx)));
            }
        }
        self.cx.run_until_parked();
    }

    /// Pump until `done`, for up to ten seconds.
    fn wait(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.pump();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Pump for a while, for what Lua does later (a search's results).
    fn settle(&mut self, ms: u64) {
        let deadline = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < deadline {
            self.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.pump();
    }

    fn type_text(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.pump();
    }

    fn active(&mut self) -> String {
        let (host, side) = (self.host.clone(), self.side);
        self.cx.read(|cx| {
            host.read(cx)
                .layout
                .active(side)
                .unwrap_or_default()
                .to_string()
        })
    }

    fn mode(&mut self) -> Option<PanelMode> {
        let dock = self.dock.clone();
        self.cx.update(|window, cx| dock.read(cx).mode(window, cx))
    }

    /// The mode the root noted the last time it drew.
    fn drawn_mode(&self) -> Option<PanelMode> {
        self.modes.borrow().last().copied().flatten()
    }

    fn stop(&mut self) -> Stop {
        let dock = self.dock.clone();
        self.cx.read(|cx| dock.read(cx).stop(cx))
    }

    /// The active widget's field whose key starts with `key`.
    fn field(&mut self, key: &str) -> Option<(String, Entity<TextField>)> {
        let widget = self.active();
        let dock = self.dock.clone();
        self.cx.read(|cx| {
            dock.read(cx)
                .state
                .borrow()
                .inputs
                .iter()
                .find(|(name, _)| {
                    widget_of_name(name) == widget && name[widget.len() + 1..].starts_with(key)
                })
                .map(|(n, f)| (n.clone(), f.clone()))
        })
    }

    fn text(&mut self, key: &str) -> String {
        let (_, f) = self.field(key).expect(key);
        self.cx.read(|cx| f.read(cx).text.clone())
    }

    fn cursor(&mut self, key: &str) -> usize {
        let (_, f) = self.field(key).expect(key);
        self.cx.read(|cx| f.read(cx).cursor())
    }

    /// Whether the field whose key starts with `key` has the keyboard.
    fn in_field(&mut self, key: &str) -> bool {
        let Some((_, f)) = self.field(key) else {
            return false;
        };
        self.cx
            .update(|window, cx| f.read(cx).focus_handle.is_focused(window))
    }

    fn on_field(&mut self, key: &str) -> bool {
        let want = self.field(key).map(|(n, _)| n);
        matches!(self.stop(), Stop::Field(n) if Some(&n) == want.as_ref())
    }

    /// Whether the keyboard's list has rows.
    fn has_rows(&mut self) -> bool {
        let (dock, host) = (self.dock.clone(), self.host.clone());
        self.cx.read(|cx| {
            let Some(model) = dock
                .read(cx)
                .state
                .borrow()
                .keyboard_list()
                .map(|l| l.model)
            else {
                return false;
            };
            host.read(cx)
                .models
                .trees
                .get(&model)
                .is_some_and(|m| !m.visible_rows().is_empty())
        })
    }

    /// `:Gpui focus {id}`: the panel, in Normal mode.
    fn focus_panel(&mut self, id: &str) {
        self.lua(&format!("vim.cmd('Gpui focus {id}')"));
        self.wait(&format!("{id} in Normal mode"), |p| {
            p.active() == id && p.mode() == Some(PanelMode::Normal)
        });
    }

    /// A click in the field: Insert mode there.
    fn click_field(&mut self, key: &str) {
        self.wait(&format!("the {key} field"), |p| p.field(key).is_some());
        let (_, f) = self.field(key).unwrap();
        let handle = self.cx.read(|cx| f.read(cx).focus_handle.clone());
        self.cx.update(|window, cx| handle.focus(window, cx));
        self.pump();
        assert_eq!(self.mode(), Some(PanelMode::Insert), "clicked into {key}");
    }

    /// The element Normal mode is on, when it's a toggle or an entry, and
    /// whether the dock draws it as the keyboard's.
    fn stop_element(&mut self) -> Option<(Element, bool)> {
        let (Stop::Control(path) | Stop::Entry(path)) = self.stop() else {
            return None;
        };
        let (dock, host, id) = (self.dock.clone(), self.host.clone(), self.active());
        self.cx.read(|cx| {
            let tree = host.read(cx).widgets.get(&id)?.tree.as_ref()?;
            let el = super::mode::element_at(tree, &path)?.clone();
            let drawn = dock.read(cx).state.borrow().keyboard_at.as_deref() == Some(path.as_str());
            Some((el, drawn))
        })
    }

    /// The icon of the toggle Normal mode is on.
    fn on_toggle(&mut self) -> Option<String> {
        match self.stop_element()? {
            (
                Element::Button {
                    icon, toggle: true, ..
                },
                true,
            ) => icon,
            _ => None,
        }
    }

    fn in_editor(&mut self) -> bool {
        let editor = self.editor.clone();
        self.cx.update(|window, _| editor.is_focused(window))
    }

    /// `:` in the panel: the keyboard in the editor, and Neovim's command
    /// line open.
    fn colon(&mut self, keys: &str) {
        self.keys(keys);
        assert!(self.in_editor(), "{keys}: the keyboard in the command line");
        assert_eq!(self.mode(), None);
        self.wait("the command line", |p| {
            p.lua_true("vim.api.nvim_get_mode().mode == 'c'")
        });
    }

    /// Type into the command line, as the editor would.
    fn cmdline_input(&mut self, keys: &str) {
        self.nvim.send_input(keys).expect("nvim_input");
    }

    /// Problems with an alpha and a beta diagnostic, Normal mode on its
    /// rows.
    fn problems_on_the_rows(&mut self) {
        self.lua(
            r#"require('gpui.problems').setup()
            require('neovim_gpui').layout({ right = { 'search', 'problems' } })
            local ns = vim.api.nvim_create_namespace('nvg-test')
            vim.diagnostic.set(ns, 0, {
              { lnum = 0, col = 0, message = 'alpha problem', severity = vim.diagnostic.severity.ERROR },
              { lnum = 1, col = 0, message = 'beta problem', severity = vim.diagnostic.severity.ERROR },
            })"#,
        );
        self.lua("vim.cmd('Gpui focus problems')");
        self.wait("the problems", |p| {
            let host = p.host.clone();
            p.cx.read(|cx| {
                host.read(cx).widgets.get("problems").is_some_and(|w| {
                    w.tree.as_ref().is_some_and(|t| {
                        let mut list = false;
                        t.visit(&mut |el| list |= matches!(el, Element::List { .. }));
                        list
                    })
                })
            })
        });
        self.lua("require('neovim_gpui').get_widget('problems'):focus({ list = true })");
        self.wait("the rows", |p| {
            p.active() == "problems" && p.stop() == Stop::Rows
        });
    }

    fn lua_true(&self, cond: &str) -> bool {
        self.lua(&format!("return {cond}")) == Value::Boolean(true)
    }
}

/// Esc from every panel's field goes to Normal mode on it, where gt moves
/// to the dock's next tab (Daniel's report, #181).
#[gpui::test]
fn esc_then_gt_from_every_panels_field(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "esc-gt") else {
        return;
    };
    let panels = [
        ("search", "query"),
        ("outline", "filter"),
        ("registers", "reg:"),
        ("agent", "prompt-"),
    ];
    for (i, (id, key)) in panels.iter().enumerate() {
        p.focus_panel(id);
        if *id == "registers" {
            // Its field edits the selected register.
            p.keys("j");
        }
        p.click_field(key);
        assert_eq!(
            p.drawn_mode(),
            Some(PanelMode::Insert),
            "{id}: drawn as Insert"
        );
        p.keys("escape");
        assert_eq!(
            p.mode(),
            Some(PanelMode::Normal),
            "{id}: Esc goes to Normal mode"
        );
        assert!(p.on_field(key), "{id}: on the field it left");
        assert_eq!(
            p.drawn_mode(),
            Some(PanelMode::Normal),
            "{id}: the mode item redrew"
        );
        p.keys("g t");
        let next = panels[(i + 1) % panels.len()].0;
        assert_eq!(p.active(), next, "{id}: gt after Esc");
        assert_eq!(
            p.mode(),
            Some(PanelMode::Normal),
            "{id}: gt keeps Normal mode"
        );
    }
    // Esc in Normal mode: the editor, and the mode item says so.
    p.keys("escape");
    assert_eq!(p.mode(), None);
    assert_eq!(p.drawn_mode(), None, "the mode item is the editor's again");
}

/// Results arriving after Esc don't take the keyboard back to the field.
#[gpui::test]
fn search_results_after_esc_stay_in_normal_mode(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "results") else {
        return;
    };
    p.lua("require('gpui.search').open({})");
    p.wait(":Search in Insert mode", |p| p.in_field("query"));
    p.type_text("foo");
    // Before the search (it waits for typing to stop) has answered.
    p.keys("escape");
    assert_eq!(p.mode(), Some(PanelMode::Normal));
    p.wait("results", |p| {
        p.lua_true("(function() local s = require('gpui.search')._state(); return s.run ~= nil and s.run.status ~= 'running' and #s.run.files > 0 end)()")
    });
    p.settle(200);
    assert_eq!(
        p.mode(),
        Some(PanelMode::Normal),
        "results took the keyboard"
    );
    assert!(p.on_field("query"));
    assert!(!p.in_field("query"));
}

/// Normal mode on a field: Vim's motions and ways into Insert mode, j/k to
/// the next field, and `/` to the main field.
#[gpui::test]
fn normal_mode_on_a_field(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "normal") else {
        return;
    };
    // The first time, Normal mode starts on the main field.
    p.focus_panel("search");
    assert!(p.on_field("query"));
    p.keys("i");
    assert!(p.in_field("query"));
    p.type_text("foo bar");
    p.keys("escape");
    // Off the end, onto the last character, as in Vim.
    assert_eq!(p.cursor("query"), 6);
    for (key, at) in [
        ("0", 0),
        ("w", 4),
        ("b", 0),
        ("e", 2),
        ("$", 6),
        ("h", 5),
        ("^", 0),
        ("l", 1),
    ] {
        p.keys(key);
        assert_eq!(p.cursor("query"), at, "{key}");
        assert_eq!(p.mode(), Some(PanelMode::Normal), "{key}");
    }
    p.keys("a");
    assert!(p.in_field("query"));
    assert_eq!(p.cursor("query"), 7, "a: at the end");
    p.keys("escape");
    p.keys("shift-i");
    assert_eq!(p.cursor("query"), 0, "I: at the start");
    p.keys("escape");
    p.keys("shift-a");
    assert_eq!(p.cursor("query"), 7, "A: at the end");
    p.keys("escape");
    p.keys("enter");
    assert!(p.in_field("query"), "Enter on a field: Insert mode");
    p.keys("ctrl-[");
    assert_eq!(p.mode(), Some(PanelMode::Normal), "Ctrl+[ leaves too");
    p.keys("c c");
    assert!(p.in_field("query"), "cc: Insert mode");
    assert_eq!(p.text("query"), "", "cc clears");
    p.type_text("baz");
    p.keys("ctrl-c");
    assert_eq!(p.mode(), Some(PanelMode::Normal), "Ctrl+C leaves too");
    p.keys("shift-s");
    assert_eq!(p.text("query"), "", "S clears");
    assert!(p.in_field("query"));
    p.type_text("foo");
    p.keys("escape");
    // j and k: to Replace, right under the query, and back, in one press
    // each; the toggles to the query's right are l's (#376).
    p.keys("j");
    assert!(p.on_field("replace"), "j to the field below");
    p.keys("k");
    assert!(p.on_field("query"), "k back");

    // `/` from anywhere: Insert mode in the main field, its text selected.
    p.keys("j j");
    p.keys("/");
    assert!(p.in_field("query"), "/ to Search's query");
    let (_, f) = p.field("query").unwrap();
    let selected = p.cx.read(|cx| f.read(cx).selection());
    assert_eq!(selected, 0..3, "/ selects the query, so typing replaces it");
    p.keys("escape");
    p.focus_panel("outline");
    p.keys("/");
    assert!(p.in_field("filter"), "/ to Outline's filter");
    p.type_text("mix");
    p.keys("escape");
    // widget:focus_input(key) does the same for the field it names.
    p.lua("require('neovim_gpui').get_widget('outline'):focus_input('filter')");
    p.wait("focus_input", |p| p.in_field("filter"));
    let (_, f) = p.field("filter").unwrap();
    let selected = p.cx.read(|cx| f.read(cx).selection());
    assert_eq!(selected, 0..3, "focus_input selects the field's text");
    p.keys("escape");
    // Registers has no main field: `/` finds a row.
    p.focus_panel("registers");
    assert_eq!(p.stop(), Stop::Rows);
    p.keys("/");
    let dock = p.dock.clone();
    assert!(p.cx.read(|cx| dock.read(cx).find_open()), "/ finds a row");
}

/// In Insert mode keys type: the panel's keys work only in Normal mode,
/// with Ctrl+O for one of them.
#[gpui::test]
fn insert_mode_types_the_panels_keys(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "insert") else {
        return;
    };
    p.lua("require('gpui.search').open({})");
    p.wait(":Search in Insert mode", |p| p.in_field("query"));
    p.type_text("gt?q");
    assert_eq!(p.text("query"), "gt?q", "typed, not run");
    assert_eq!(p.active(), "search");
    assert_eq!(p.mode(), Some(PanelMode::Insert));
    // Ctrl+O runs one Normal-mode key, then Insert mode comes back: here in
    // the next panel's main field.
    p.keys("ctrl-o g t");
    p.wait("Insert mode in Outline's filter", |p| {
        p.active() == "outline" && p.in_field("filter")
    });
    assert_eq!(
        p.drawn_mode(),
        Some(PanelMode::Insert),
        "the mode item redrew"
    );

    // The Agent panel's Ctrl+N (new thread) doesn't run from its prompt.
    p.lua("vim.cmd('AgentPanel')");
    p.wait("the Agent prompt", |p| {
        p.active() == "agent" && p.in_field("prompt-")
    });
    let thread = p.lua("return require('gpui.agent')._state().thread");
    p.keys("ctrl-n");
    p.settle(100);
    assert_eq!(
        p.lua("return require('gpui.agent')._state().thread"),
        thread
    );
    assert!(p.in_field("prompt-"), "Ctrl+N in Insert mode");
}

/// Alt+A allows a pending permission request from the Agent prompt, in
/// Insert mode: the one exception to the rule.
#[gpui::test]
fn alt_a_allows_from_the_agent_prompt(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "alt-a") else {
        return;
    };
    p.lua("require('gpui.agent').send('please edit')");
    let state = "require('gpui.agent')._state()";
    p.wait("a permission request", |p| {
        p.lua_true(&format!(
            "vim.iter({state}.entries):any(function(e) return e.kind == 'permission' and not e.answered end)"
        ))
    });
    p.lua("vim.cmd('AgentPanel')");
    p.wait("the Agent prompt", |p| {
        p.active() == "agent" && p.in_field("prompt-")
    });
    p.keys("alt-a");
    p.wait("the edit", |p| {
        p.lua_true(&format!("{state}.status == 'idle'"))
    });
    assert_eq!(
        std::fs::read_to_string(p.dir.join("notes.txt")).unwrap(),
        "edited by agent\n"
    );
    assert!(p.in_field("prompt-"), "still typing");
}

/// Search's toggles are stops to the right of its query, and Enter or
/// Space presses them. Its plain buttons (Replace all) aren't stops. hjkl
/// go by the layout: l from the query to the toggles beside it, j to
/// Replace below it, and nowhere with nothing that way (#376).
#[gpui::test]
fn search_toggles_are_stops(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "toggles") else {
        return;
    };
    let search = "require('gpui.search')._state()";
    p.focus_panel("search");
    assert!(p.on_field("query"));
    // Nothing above or left of the query: k and h stay.
    p.keys("k");
    assert!(p.on_field("query"), "k: nothing above");
    p.keys("h");
    assert!(p.on_field("query"), "h: nothing to the left");
    p.keys("l");
    assert_eq!(
        p.on_toggle().as_deref(),
        Some("case-sensitive"),
        "l to Match case"
    );
    assert_eq!(p.mode(), Some(PanelMode::Normal));
    let dock = p.dock.clone();
    let help = p.cx.read(|cx| dock.read(cx).help_entries(cx));
    assert!(
        help.iter()
            .any(|e| e.press.as_deref() == Some("<CR>")
                && spans_text(&e.label) == "Toggle or choose"),
        "? lists Enter on a toggle"
    );
    p.keys("enter");
    p.wait("Match case on", |p| p.lua_true(&format!("{search}.case")));
    assert_eq!(
        p.on_toggle().as_deref(),
        Some("case-sensitive"),
        "Enter stays on it"
    );
    p.keys("space");
    p.wait("Match case off", |p| {
        p.lua_true(&format!("not {search}.case"))
    });
    p.keys("l");
    assert_eq!(p.on_toggle().as_deref(), Some("whole-word"));
    p.keys("l");
    assert_eq!(p.on_toggle().as_deref(), Some("regex"));
    p.keys("space");
    p.wait("regex on", |p| p.lua_true(&format!("{search}.regex")));
    p.keys("l");
    assert_eq!(p.on_toggle().as_deref(), Some("regex"), "l: nothing right");
    p.keys("k");
    assert_eq!(p.on_toggle().as_deref(), Some("regex"), "k: nothing above");
    // Down to the row below, past Replace all, a plain button.
    p.keys("j");
    assert!(p.on_field("replace"), "j past Replace all");
    p.keys("l");
    assert!(p.on_field("replace"), "l: Replace all isn't a stop");
    p.keys("j j");
    assert!(p.on_field("exclude"));
    p.keys("j");
    assert!(p.on_field("exclude"), "j: nothing below the fields");
    p.keys("k k k");
    assert!(p.on_field("query"), "k: up the fields to the query");
    p.keys("l l h");
    assert_eq!(p.on_toggle().as_deref(), Some("case-sensitive"), "h back");
    p.keys("h");
    assert!(p.on_field("query"), "h back onto the query");
    // `/` from a toggle: Insert mode in the query. Esc, and Esc from a
    // toggle: the editor.
    p.keys("l /");
    assert!(p.in_field("query"), "/ from a toggle");
    p.keys("escape l escape");
    assert_eq!(p.mode(), None, "Esc from a toggle goes to the editor");
}

/// On a field, h and l move in its text, and go to the stop on that side
/// only from the start or end of the line (#376).
#[gpui::test]
fn h_and_l_leave_a_field_at_its_ends(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "field-hl") else {
        return;
    };
    p.focus_panel("search");
    p.keys("i");
    p.type_text("ab");
    p.keys("escape");
    assert_eq!(p.cursor("query"), 1, "on the b");
    p.keys("h");
    assert_eq!(p.cursor("query"), 0, "h moves in the text");
    p.keys("h");
    assert!(p.on_field("query"), "h at the start: nothing to the left");
    assert_eq!(p.cursor("query"), 0);
    // Held down, l repeats to the end of the text and stops there.
    let held = |p: &mut Panels, key: &'static str| {
        p.cx.simulate_event(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke {
                key_char: Some(key.to_string()),
                ..gpui::Keystroke::parse(key).unwrap()
            },
            is_held: true,
            prefer_character_input: false,
        });
        p.pump();
    };
    held(&mut p, "l");
    assert_eq!(p.cursor("query"), 1, "l moves in the text");
    held(&mut p, "l");
    assert!(p.on_field("query"), "a repeat of l stays in the field");
    assert_eq!(p.cursor("query"), 1);
    p.keys("l");
    assert_eq!(
        p.on_toggle().as_deref(),
        Some("case-sensitive"),
        "l at the end of the line: the toggle beside"
    );
}

/// Problems: a severity filter and the Current file toggle above the tree.
/// j and k on the rows still move by row; k off the first row goes up
/// through the controls, j back down to the rows, and Tab keeps its order
/// (#376).
#[gpui::test]
fn hjkl_in_a_panel_of_controls_and_a_list(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "problems-hjkl") else {
        return;
    };
    p.problems_on_the_rows();
    let selected = |p: &mut Panels| {
        let (dock, host) = (p.dock.clone(), p.host.clone());
        p.cx.read(|cx| {
            let model = dock.read(cx).state.borrow().keyboard_list()?.model;
            host.read(cx).selection.get(&model).cloned()
        })
    };
    p.keys("g g");
    let first = selected(&mut p).expect("a selected row");
    p.keys("j");
    let second = selected(&mut p).expect("a selected row");
    assert_ne!(first, second, "j: the next row");
    assert_eq!(p.stop(), Stop::Rows);
    p.keys("k");
    assert_eq!(selected(&mut p), Some(first.clone()), "k: the row above");
    assert_eq!(p.stop(), Stop::Rows);
    // Off the first row: up. In the test's narrow dock the controls' row
    // wraps, so Current file sits under the filter, both left-aligned.
    p.keys("k");
    assert_eq!(p.on_toggle().as_deref(), Some("file"), "k: Current file");
    p.keys("l");
    assert_eq!(
        p.on_toggle().as_deref(),
        Some("file"),
        "l: Expand all isn't a stop"
    );
    p.keys("k");
    assert!(
        matches!(p.stop_element(), Some((Element::Select { .. }, true))),
        "k: the filter above"
    );
    p.keys("h l k");
    assert!(
        matches!(p.stop_element(), Some((Element::Select { .. }, true))),
        "h, l, k: nothing beside or above the filter"
    );
    p.keys("j");
    assert_eq!(p.on_toggle().as_deref(), Some("file"), "j: Current file");
    p.keys("j");
    assert_eq!(p.stop(), Stop::Rows, "j: down to the rows");
    assert_eq!(selected(&mut p), Some(first), "on the row it left");
    // h on a top row with nothing to close: nothing to the left, stay.
    p.keys("h");
    assert_eq!(p.stop(), Stop::Rows);
    // Tab order is as it was: Shift+Tab to Current file, the stop before.
    p.keys("shift-tab");
    assert_eq!(p.on_toggle().as_deref(), Some("file"));
    p.keys("shift-tab");
    assert!(matches!(
        p.stop_element(),
        Some((Element::Select { .. }, true))
    ));
}

/// The Agent panel's entries are stops above its prompt: k goes up
/// through them, j back down to the prompt, and Enter opens a Thinking
/// section.
#[gpui::test]
fn agent_entries_are_stops(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "entries") else {
        return;
    };
    let state = "require('gpui.agent')._state()";
    p.lua("require('gpui.agent').send('hello')");
    p.wait("the answer", |p| {
        p.lua_true(&format!(
            "{state}.status == 'idle' and #{state}.entries >= 3"
        ))
    });
    p.lua("vim.cmd('AgentPanel')");
    p.wait("the Agent prompt", |p| {
        p.active() == "agent" && p.in_field("prompt-")
    });
    p.keys("escape");
    assert!(p.on_field("prompt-"));
    // Up through the entries, each drawn as the keyboard's, to the first.
    let mut seen = Vec::new();
    loop {
        p.keys("k");
        match p.stop() {
            // The first entry, with no stop above it: k stays.
            Stop::Entry(path) if seen.last() == Some(&path) => break,
            Stop::Entry(path) => {
                assert!(!seen.contains(&path), "k moves up: {path} again");
                let (_, drawn) = p.stop_element().expect("the entry");
                assert!(drawn, "{path} drawn as the keyboard's");
                seen.push(path);
            }
            _ => break,
        }
        assert!(seen.len() < 20, "k never left the entries");
    }
    assert!(seen.len() >= 3, "the thread's entries are stops: {seen:?}");
    // Back down: j goes over the same entries, then onto the prompt.
    if !matches!(p.stop(), Stop::Entry(_)) {
        // k left the entries for a stop above them.
        p.keys("j");
    }
    for path in seen.iter().rev() {
        assert_eq!(p.stop(), Stop::Entry(path.clone()));
        p.keys("j");
    }
    assert!(p.on_field("prompt-"), "j from the last entry to the prompt");
    assert_eq!(p.mode(), Some(PanelMode::Normal));

    // Enter on the Thinking section opens it.
    let thinking = seen.iter().find(|path| {
        let dock = p.dock.clone();
        p.cx.read(|cx| {
            let host = dock.read(cx).host.read(cx);
            host.widgets["agent"]
                .tree
                .as_ref()
                .and_then(|t| super::mode::element_at(t, path))
                .is_some_and(|el| matches!(el, Element::Section { .. }))
        })
    });
    let thinking = thinking.expect("a Thinking entry").clone();
    while p.stop() != Stop::Entry(thinking.clone()) {
        p.keys("k");
    }
    let open = |p: &mut Panels| {
        let host = p.host.clone();
        p.cx.read(|cx| {
            host.read(cx)
                .collapsed
                .iter()
                .any(|((w, _), shut)| w == "agent" && !shut)
        })
    };
    assert!(!open(&mut p));
    p.keys("enter");
    assert!(open(&mut p), "Enter opens the section");
    assert_eq!(p.mode(), Some(PanelMode::Normal));
}

/// A panel with no list and no main field: j goes onto its first stop, a
/// checkbox, where Space ticks it; Enter on a dropdown opens its menu, and
/// picking from it keeps the keyboard there.
#[gpui::test]
fn checkbox_and_dropdown_stops(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "controls") else {
        return;
    };
    p.lua(
        r#"local gui = require('neovim_gpui')
        vim.g.cb, vim.g.drop = false, 'x'
        local w = gui.widget({ id = 'demo', title = 'Demo' })
        local function draw()
          w:set(gui.col({
            gui.checkbox({ label = 'Wrap', checked = vim.g.cb,
              on_change = function(v) vim.g.cb = v; draw() end }),
            gui.button({ label = 'Plain', on_click = function() end }),
            gui.select({ items = { { value = 'x' }, { value = 'y' } }, value = vim.g.drop,
              on_change = function(v) vim.g.drop = v; draw() end }),
          }))
        end
        draw()
        gui.layout({ right = { 'search', 'demo' } })"#,
    );
    p.wait("the demo panel", |p| {
        let host = p.host.clone();
        p.cx.read(|cx| {
            host.read(cx)
                .widgets
                .get("demo")
                .is_some_and(|w| w.tree.is_some())
        })
    });
    p.focus_panel("demo");
    assert_eq!(p.stop(), Stop::Rows, "nowhere yet");
    p.keys("j");
    assert!(
        matches!(p.stop_element(), Some((Element::Checkbox { .. }, true))),
        "j onto the checkbox"
    );
    p.keys("space");
    p.wait("ticked", |p| p.lua_true("vim.g.cb"));
    p.keys("j");
    assert!(
        matches!(p.stop_element(), Some((Element::Select { .. }, true))),
        "j past the plain button to the select"
    );
    p.keys("enter");
    let dock = p.dock.clone();
    assert!(
        p.cx.read(|cx| dock.read(cx).state.borrow().menu.is_some()),
        "Enter opens the dropdown's menu"
    );
    p.keys("j enter");
    p.wait("the choice", |p| p.lua_true("vim.g.drop == 'y'"));
    assert!(matches!(
        p.stop_element(),
        Some((Element::Select { .. }, _))
    ));
    p.keys("k");
    assert!(matches!(
        p.stop_element(),
        Some((Element::Checkbox { .. }, _))
    ));
    assert_eq!(p.mode(), Some(PanelMode::Normal));
}

/// Space on a tree row opens or shuts it: a plain space comes as the
/// character it types, and the dock reads it as `<Space>`.
#[gpui::test]
fn space_expands_a_row(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "space") else {
        return;
    };
    p.lua("require('gpui.search').open({ query = 'foo' })");
    p.wait("results", |p| {
        p.lua_true("(function() local s = require('gpui.search')._state(); return s.run ~= nil and s.run.status ~= 'running' and #s.run.files > 0 end)()")
    });
    p.lua("require('neovim_gpui').get_widget('search'):focus({ list = true })");
    p.wait("the results in Normal mode", |p| {
        p.mode() == Some(PanelMode::Normal) && p.stop() == Stop::Rows
    });
    p.keys("g g");
    let row = |p: &mut Panels| {
        let (dock, host) = (p.dock.clone(), p.host.clone());
        p.cx.read(|cx| {
            let model = dock.read(cx).state.borrow().keyboard_list()?.model;
            let h = host.read(cx);
            let key = h.selection.get(&model)?.clone();
            let m = h.models.trees.get(&model)?;
            Some((key.clone(), m.item(&key)?.has_children, m.is_expanded(&key)))
        })
    };
    p.settle(300);
    let (file, folder, open) = row(&mut p).expect("a selected row");
    assert!(folder, "{file} has matches under it");
    p.keys("space");
    p.wait("Space toggles it", |p| {
        row(p).is_some_and(|(k, _, o)| k == file && o != open)
    });
    p.keys("space");
    p.wait("and back", |p| {
        row(p).is_some_and(|(k, _, o)| k == file && o == open)
    });
}

/// Tab and Shift+Tab in a one-line field: Normal mode on the next or
/// previous stop, as j and k from the field, drawn as the keyboard's, with
/// its keys in `?`. With no stop that way, Insert mode goes on (#220).
#[gpui::test]
fn tab_from_a_one_line_field_goes_to_the_next_stop(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "tab") else {
        return;
    };
    let help = |p: &mut Panels| {
        let dock = p.dock.clone();
        p.cx.read(|cx| dock.read(cx).help_entries(cx))
    };
    p.lua("require('gpui.search').open({})");
    p.wait(":Search in Insert mode", |p| p.in_field("query"));
    p.type_text("foo");
    // No stop above the query: still typing.
    p.keys("shift-tab");
    assert!(p.in_field("query"), "Shift+Tab with no stop above");
    assert_eq!(p.text("query"), "foo");
    p.keys("tab");
    assert_eq!(
        p.on_toggle().as_deref(),
        Some("case-sensitive"),
        "Tab to Match case"
    );
    assert_eq!(p.mode(), Some(PanelMode::Normal));
    assert_eq!(
        p.drawn_mode(),
        Some(PanelMode::Normal),
        "the mode item says NORMAL"
    );
    assert!(
        help(&mut p)
            .iter()
            .any(|e| spans_text(&e.label) == "Toggle or choose"),
        "? lists the toggle's keys"
    );
    assert_eq!(p.text("query"), "foo", "Tab didn't type");
    // `?` on a one-line field names Tab.
    p.keys("shift-tab");
    assert!(p.on_field("query"));
    assert!(
        help(&mut p)
            .iter()
            .any(|e| e.key.as_deref() == Some("<Tab>/<S-Tab>")),
        "? lists Tab on a one-line field"
    );

    // Shift+Tab from the replace field: back past Replace all, a plain
    // button, onto Regex, the stop before in tree order.
    p.keys("j");
    assert!(p.on_field("replace"));
    p.keys("i");
    assert!(p.in_field("replace"));
    p.keys("shift-tab");
    assert_eq!(
        p.on_toggle().as_deref(),
        Some("regex"),
        "Shift+Tab to Regex"
    );
    assert_eq!(p.mode(), Some(PanelMode::Normal));

    // Outline's filter: Tab to Follow cursor, the next stop.
    p.focus_panel("outline");
    p.keys("/");
    assert!(p.in_field("filter"));
    p.keys("tab");
    assert_eq!(
        p.on_toggle().as_deref(),
        Some("crosshair"),
        "Tab to Follow cursor"
    );
    assert_eq!(p.mode(), Some(PanelMode::Normal));
    assert_eq!(p.drawn_mode(), Some(PanelMode::Normal));

    // The Agent prompt, of many lines, keeps Tab as it was.
    p.lua("vim.cmd('AgentPanel')");
    p.wait("the Agent prompt", |p| {
        p.active() == "agent" && p.in_field("prompt-")
    });
    p.type_text("hi");
    p.keys("tab");
    p.keys("shift-tab");
    assert!(p.in_field("prompt-"), "Tab in the Agent prompt");
    assert_eq!(p.text("prompt-"), "hi\t\t", "Tab types there, as before");
    assert_eq!(p.mode(), Some(PanelMode::Insert));
}

/// `:` in Normal mode opens Neovim's command line with the keyboard; once
/// its command has run, or Esc cancelled it, the keyboard is back on the
/// stop it left, in Normal mode (#221).
#[gpui::test]
fn colon_runs_a_command_and_comes_back(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "colon") else {
        return;
    };
    // On Search's Match case toggle.
    p.focus_panel("search");
    p.keys("l");
    let stop = p.stop();
    assert!(matches!(stop, Stop::Control(_)), "on a toggle: {stop:?}");
    p.colon(":");
    p.cmdline_input("let g:ran = 1<CR>");
    p.wait("back in Search", |p| p.mode() == Some(PanelMode::Normal));
    assert!(p.lua_true("vim.g.ran == 1"), "the command ran");
    assert_eq!(p.active(), "search");
    assert_eq!(p.stop(), stop, "on the stop it left");
    assert_eq!(p.drawn_mode(), Some(PanelMode::Normal));

    // Esc cancels, and comes back too; so does Ctrl+C.
    for cancel in ["<Esc>", "<C-c>"] {
        p.colon(":");
        p.cmdline_input(&format!("let g:ran = 2{cancel}"));
        p.wait("back after cancelling", |p| {
            p.mode() == Some(PanelMode::Normal)
        });
        assert!(p.lua_true("vim.g.ran == 1"), "{cancel}: nothing ran");
        assert_eq!(p.stop(), stop, "{cancel}");
    }

    // On the rows, the same.
    p.lua("require('neovim_gpui').get_widget('search'):focus({ list = true })");
    p.wait("the rows", |p| p.stop() == Stop::Rows);
    p.colon(":");
    p.cmdline_input("echo 1<CR>");
    p.wait("back on the rows", |p| p.mode() == Some(PanelMode::Normal));
    assert_eq!(p.stop(), Stop::Rows);

    // `?` lists it.
    p.keys("?");
    let listed = p.cx.read(|cx| {
        p.dock
            .read(cx)
            .state
            .borrow()
            .menu
            .as_ref()
            .is_some_and(|m| m.entries.iter().any(|e| e.key.as_deref() == Some(":")))
    });
    assert!(listed, "? lists :");
}

/// A command that changes the tab page (`:tabnext`, `:tabprevious`,
/// `:tabnew`, `:{n}tabnext`) comes back to the panel too: the new tab
/// page's window isn't a move of the keyboard (#312).
#[gpui::test]
fn a_tab_page_change_comes_back(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "colon-tabpage") else {
        return;
    };
    p.lua("vim.cmd('tabnew | tabfirst')");
    p.focus_panel("search");
    let stop = p.stop();
    for (cmd, tab) in [
        ("tabnext", 2),
        ("tabprevious", 1),
        ("2tabnext", 2),
        ("tabnew", 3),
    ] {
        p.colon(":");
        p.cmdline_input(&format!("{cmd}<CR>"));
        p.wait(cmd, |p| p.mode() == Some(PanelMode::Normal));
        assert!(
            p.lua_true(&format!("vim.fn.tabpagenr() == {tab}")),
            ":{cmd} ran"
        );
        assert_eq!(p.active(), "search", ":{cmd}");
        assert_eq!(p.stop(), stop, ":{cmd}: on the stop it left");
        assert!(!p.in_editor(), ":{cmd}");
    }
}

/// A command that moves the keyboard itself keeps it there; one that hides
/// the panel's dock leaves it in the editor (#221).
#[gpui::test]
fn a_command_that_moves_the_keyboard_wins(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "colon-moves") else {
        return;
    };
    // `gui.focus_editor()`: the editor.
    p.focus_panel("search");
    p.colon(":");
    p.cmdline_input("lua require('neovim_gpui').focus_editor()<CR>");
    p.settle(300);
    assert!(p.in_editor(), "gui.focus_editor()");
    assert_eq!(p.mode(), None);

    // A command for another window (`:wincmd w`): the editor.
    p.lua("vim.cmd('vsplit')");
    p.focus_panel("search");
    p.colon(":");
    p.cmdline_input("wincmd w<CR>");
    p.settle(300);
    assert!(p.in_editor(), ":wincmd w");

    // Another panel's focus: that panel.
    p.focus_panel("search");
    p.colon(":");
    p.cmdline_input("Gpui focus outline<CR>");
    p.wait("Outline", |p| {
        p.active() == "outline" && p.mode() == Some(PanelMode::Normal)
    });

    // `:Gpui toggle right` hides the panel's dock: the editor.
    p.focus_panel("search");
    p.colon(":");
    p.cmdline_input("Gpui toggle right<CR>");
    p.settle(300);
    let shown = p.cx.read(|cx| p.host.read(cx).layout.visible(Side::Right));
    assert!(!shown, "the dock closed");
    assert!(p.in_editor(), ":Gpui toggle right");
    assert_eq!(p.mode(), None);
}

/// Ctrl+O `:` from Insert mode runs one command line, then goes back to
/// Insert mode in the field (#221). In Insert mode `:` types.
#[gpui::test]
fn ctrl_o_colon_comes_back_to_insert_mode(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "ctrl-o-colon") else {
        return;
    };
    p.lua("require('gpui.search').open({})");
    p.wait(":Search in Insert mode", |p| p.in_field("query"));
    p.type_text("a:b");
    assert_eq!(p.text("query"), "a:b", "typed, not run");
    p.colon("ctrl-o :");
    p.cmdline_input("let g:ran = 1<CR>");
    p.wait("Insert mode in the query", |p| p.in_field("query"));
    assert!(p.lua_true("vim.g.ran == 1"));
    assert_eq!(p.mode(), Some(PanelMode::Insert));
    p.type_text("c");
    assert_eq!(p.text("query"), "a:bc", "typing goes on at the end");

    // As Vim's i_CTRL-O: a key that moves the cursor keeps it moved.
    p.keys("ctrl-o 0");
    p.type_text("x");
    assert_eq!(p.text("query"), "xa:bc");
}

/// A command that asks something after its command line closes (`input()`,
/// `:s///c`) keeps the keyboard in the editor until it's answered; then it
/// comes back to the panel (#221).
#[gpui::test]
fn a_prompt_after_the_command_keeps_the_keyboard(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "colon-prompt") else {
        return;
    };
    p.focus_panel("search");
    let stop = p.stop();

    // input(): another command line, after the first closed.
    p.colon(":");
    p.cmdline_input("let g:said = input('say: ')<CR>");
    p.settle(300);
    assert!(p.in_editor(), "input() still asking");
    assert!(p.lua_true("vim.api.nvim_get_mode().mode == 'c'"));
    p.cmdline_input("hi<CR>");
    p.wait("back after input()", |p| {
        p.mode() == Some(PanelMode::Normal)
    });
    assert!(p.lua_true("vim.g.said == 'hi'"));
    assert_eq!(p.stop(), stop);

    // :s///c asks at each match.
    p.colon(":");
    p.cmdline_input("%s/foo/baz/gc<CR>");
    p.settle(300);
    assert!(p.in_editor(), ":s///c still asking");
    p.cmdline_input("y");
    p.settle(200);
    assert!(p.in_editor(), ":s///c asking about the second match");
    p.cmdline_input("y");
    p.wait("back after :s///c", |p| p.mode() == Some(PanelMode::Normal));
    assert!(p.lua_true("vim.fn.getline(1) == 'baz bar' and vim.fn.getline(2) == 'baz'"));
    assert_eq!(p.stop(), stop);
}

/// On a field in Normal mode, Vim's editing keys don't run the panel's row
/// actions or its buttons' letter keys: Search's `x` (Dismiss), `r`
/// (Replace) and `R` (Replace all) do nothing to the results (#237).
#[gpui::test]
fn search_row_actions_do_nothing_on_a_field(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "field-x") else {
        return;
    };
    p.lua("require('gpui.search').open({ query = 'foo', replace = 'baz' })");
    p.wait("results", |p| {
        p.lua_true("(function() local s = require('gpui.search')._state(); return s.run ~= nil and s.run.status ~= 'running' and #s.run.files > 0 end)()")
    });
    // A result selected, then Normal mode on the query.
    p.lua("require('neovim_gpui').get_widget('search'):focus({ list = true })");
    p.wait("the results in Normal mode", |p| {
        p.mode() == Some(PanelMode::Normal) && p.stop() == Stop::Rows
    });
    p.keys("g g j");
    p.keys("/");
    assert!(p.in_field("query"));
    p.keys("escape");
    assert!(p.on_field("query"));
    // `?` lists neither the row actions nor Replace all here.
    let dock = p.dock.clone();
    let help = p.cx.read(|cx| dock.read(cx).help_entries(cx));
    for key in ["x", "r", "R"] {
        assert!(
            !help.iter().any(|e| e.key.as_deref() == Some(key)),
            "? lists {key} on the field"
        );
    }
    p.keys("x r shift-r");
    p.settle(300);
    let unchanged = "vim.deep_equal(vim.fn.getbufline('notes.txt', 1, '$'), { 'foo bar', 'foo' })";
    assert!(p.lua_true(unchanged), "nothing replaced");
    assert!(
        p.lua_true("next(require('gpui.search')._state().dismissed) == nil"),
        "nothing dismissed"
    );
    assert_eq!(p.text("query"), "foo");
    assert!(p.on_field("query"));
    assert_eq!(p.mode(), Some(PanelMode::Normal));
    // On the rows, `x` still dismisses.
    p.keys("j j j j j j j");
    assert_eq!(p.stop(), Stop::Rows);
    p.keys("x");
    p.wait("dismissed", |p| {
        p.lua_true("next(require('gpui.search')._state().dismissed) ~= nil")
    });
}

/// Registers' `X` (Clear) and `p` (Paste) do nothing on the register's
/// field in Normal mode (#237).
#[gpui::test]
fn registers_clear_does_nothing_on_the_field(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "field-X") else {
        return;
    };
    p.focus_panel("registers");
    p.wait("the registers", |p| p.has_rows());
    // Onto a register with "hello" in it.
    p.keys("/");
    p.type_text("hello");
    p.keys("enter");
    assert_eq!(p.stop(), Stop::Rows);
    p.click_field("reg:");
    let (name, _) = p.field("reg:").unwrap();
    let reg = name.split(':').nth(1).expect("the register").to_string();
    let had = format!("vim.fn.getreg({reg:?}) == 'hello'");
    assert!(p.lua_true(&had), "{reg} has hello");
    p.keys("escape");
    assert!(p.on_field("reg:"));
    p.keys("shift-x p");
    p.settle(300);
    assert!(p.lua_true(&had), "X cleared {reg}");
    assert!(
        p.lua_true("vim.deep_equal(vim.fn.getbufline('notes.txt', 1, '$'), { 'foo bar', 'foo' })"),
        "p pasted"
    );
    assert!(p.on_field("reg:"));
    assert_eq!(p.mode(), Some(PanelMode::Normal));
}

/// Registers' `P` (a widget key) does nothing on the register's field in
/// Normal mode, and still pastes with Normal mode on the rows (#300).
#[gpui::test]
fn registers_paste_before_only_on_the_rows(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "field-P") else {
        return;
    };
    p.focus_panel("registers");
    p.wait("the registers", |p| p.has_rows());
    fn find_hello(p: &mut Panels) {
        p.keys("/");
        p.type_text("hello");
        p.keys("enter");
        assert_eq!(p.stop(), Stop::Rows);
    }
    find_hello(&mut p);
    p.click_field("reg:");
    p.keys("escape");
    assert!(p.on_field("reg:"));
    p.keys("shift-p");
    p.settle(300);
    let untouched = "vim.deep_equal(vim.fn.getbufline('notes.txt', 1, '$'), { 'foo bar', 'foo' })";
    assert!(p.lua_true(untouched), "P on the field pasted");
    assert!(p.on_field("reg:"));
    assert_eq!(p.mode(), Some(PanelMode::Normal));
    // On the rows, P pastes before the cursor.
    find_hello(&mut p);
    p.keys("shift-p");
    p.wait("P pasted", |p| {
        p.lua_true(
            "table.concat(vim.fn.getbufline('notes.txt', 1, '$'), '\\n'):find('hello') ~= nil",
        )
    });
}

/// `c` and a motion on a field changes that text and enters Insert mode;
/// any other key after `c` cancels it (#237).
#[gpui::test]
fn c_and_a_motion_on_a_field(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "cw") else {
        return;
    };
    p.lua("require('gpui.search').open({})");
    p.wait(":Search in Insert mode", |p| p.in_field("query"));
    p.type_text("foo bar");
    p.keys("escape 0");
    p.keys("c w");
    assert!(p.in_field("query"), "cw: Insert mode");
    assert_eq!(p.text("query"), " bar", "cw changes the word");
    p.type_text("baz");
    assert_eq!(p.text("query"), "baz bar");
    p.keys("escape");
    p.keys("c x");
    assert_eq!(p.mode(), Some(PanelMode::Normal), "cx cancels");
    assert_eq!(p.text("query"), "baz bar");
    // The `x` after `c` is gone too: the next key is a key of its own.
    p.keys("w c $");
    assert!(p.in_field("query"), "c$: Insert mode");
    assert_eq!(p.text("query"), "baz ");
}

/// Tab and Shift+Tab in Normal mode go to the next or previous stop, as j
/// and k.
#[gpui::test]
fn tab_in_normal_mode_goes_to_the_next_stop(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "normal-tab") else {
        return;
    };
    p.focus_panel("search");
    assert!(p.on_field("query"));
    p.keys("tab");
    assert_eq!(p.on_toggle().as_deref(), Some("case-sensitive"));
    p.keys("tab");
    assert_eq!(p.on_toggle().as_deref(), Some("whole-word"));
    p.keys("shift-tab shift-tab");
    assert!(p.on_field("query"), "Shift+Tab back");
    assert_eq!(p.mode(), Some(PanelMode::Normal));
}

/// `/` from Problems' Current file toggle, then Enter: Normal mode on the
/// rows, at the found row, where Enter opens it. `?` lists Find from the
/// toggle too (#238).
#[gpui::test]
fn find_from_a_toggle_lands_on_the_rows(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "find-toggle") else {
        return;
    };
    p.problems_on_the_rows();
    p.keys("g g k");
    assert_eq!(
        p.on_toggle().as_deref(),
        Some("file"),
        "k onto Current file"
    );
    let dock = p.dock.clone();
    let help = p.cx.read(|cx| dock.read(cx).help_entries(cx));
    assert!(
        help.iter()
            .any(|e| e.key.as_deref() == Some("/") && spans_text(&e.label) == "Find"),
        "? lists Find on a toggle"
    );
    // Esc from the find field: back on the toggle.
    p.keys("/");
    assert!(p.cx.read(|cx| dock.read(cx).find_open()));
    p.type_text("beta");
    p.keys("escape");
    assert_eq!(p.on_toggle().as_deref(), Some("file"), "Esc: the toggle");
    // Enter: the rows, at the found row.
    p.keys("/");
    p.type_text("beta");
    p.keys("enter");
    assert_eq!(p.stop(), Stop::Rows, "Enter: the rows");
    assert_eq!(p.mode(), Some(PanelMode::Normal));
    p.keys("enter");
    p.wait("the problem opened", |p| {
        p.lua_true("vim.api.nvim_win_get_cursor(0)[1] == 2")
    });
    assert!(
        p.lua_true("not require('gpui.problems')._state().current_file"),
        "Enter didn't press the toggle"
    );
}

/// Ctrl+O `/` from Registers' field (it has no main field: `/` finds a
/// row): once the find field closes, Insert mode in the field again, and
/// no Ctrl+O is left over (#238).
#[gpui::test]
fn ctrl_o_find_comes_back_to_insert_mode(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "ctrl-o-find") else {
        return;
    };
    p.focus_panel("registers");
    p.wait("the registers", |p| p.has_rows());
    p.keys("j");
    p.click_field("reg:");
    let dock = p.dock.clone();
    for close in ["escape", "enter"] {
        p.keys("ctrl-o /");
        assert!(
            p.cx.read(|cx| dock.read(cx).find_open()),
            "{close}: / finds"
        );
        p.keys(close);
        assert!(p.in_field("reg:"), "{close}: Insert mode in the field");
        assert_eq!(p.mode(), Some(PanelMode::Insert));
    }
    // Normal mode stays Normal mode afterwards.
    p.keys("escape");
    assert!(p.on_field("reg:"));
    p.keys("l");
    assert_eq!(p.mode(), Some(PanelMode::Normal), "no Ctrl+O left over");
}

/// Ctrl+O then Esc (or Ctrl+[): back to Insert mode in the field, as in
/// Vim, not to the editor (#270).
#[gpui::test]
fn ctrl_o_then_esc_comes_back_to_insert_mode(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "ctrl-o-esc") else {
        return;
    };
    p.focus_panel("search");
    p.click_field("query");
    p.type_text("ab");
    for esc in ["escape", "ctrl-["] {
        p.keys(&format!("ctrl-o {esc}"));
        assert!(!p.in_editor(), "{esc}: the panel keeps the keyboard");
        assert!(p.in_field("query"), "{esc}: Insert mode in the query");
        assert_eq!(p.mode(), Some(PanelMode::Insert), "{esc}");
    }
    p.type_text("c");
    assert_eq!(p.text("query"), "abc", "typing goes on at the end");
    // No Ctrl+O left over: Esc is Normal mode, then the editor.
    p.keys("escape");
    assert_eq!(p.mode(), Some(PanelMode::Normal));
    p.keys("escape");
    assert!(p.in_editor());
}

/// Ctrl+O and a key that leaves the fields: back to Insert mode in the
/// field Ctrl+O left, in a panel with no main field (Registers) and in a
/// field that isn't the main one (Search's exclude) (#271).
#[gpui::test]
fn ctrl_o_off_the_field_comes_back_to_it(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "ctrl-o-off-field") else {
        return;
    };
    p.lua("vim.fn.setreg('a', 'alpha')");
    p.focus_panel("registers");
    p.wait("the registers", |p| p.has_rows());
    p.keys("/");
    p.type_text("alpha");
    p.keys("enter");
    assert_eq!(p.stop(), Stop::Rows, "found");
    p.click_field("count");
    // `n` finds the next row: the keyboard on the rows.
    p.keys("ctrl-o n");
    assert!(p.in_field("count"), "Registers: Insert mode in the count");
    assert_eq!(p.mode(), Some(PanelMode::Insert));

    p.lua("require('gpui.search').open({ query = 'foo' })");
    p.wait("results", |p| {
        p.lua_true("(function() local s = require('gpui.search')._state(); return s.run ~= nil and s.run.status ~= 'running' and #s.run.files > 0 end)()")
    });
    p.click_field("exclude");
    // j: past the last field, onto the results.
    p.keys("ctrl-o j");
    assert!(p.in_field("exclude"), "Search: Insert mode in the exclude");
    assert_eq!(p.mode(), Some(PanelMode::Insert));
}

/// A dock closed with the keyboard in it gives it back to the editor,
/// however it closed: the toggle shortcut or the title bar's button (both
/// `Host::toggle_dock`), `:Gpui toggle`, `:Gpui close` and a plugin's
/// `widget:hide()`, as `q` does (#218). Every dock. Closed without the
/// keyboard in it, the dock leaves the keyboard where it is.
#[gpui::test]
fn closing_a_focused_dock_gives_the_editor_the_keyboard(cx: &mut TestAppContext) {
    for side in Side::ALL {
        let name = side.name();
        let Some(mut p) = start_in(cx, &format!("close-{name}"), side) else {
            return;
        };
        let shown = |p: &mut Panels| p.cx.read(|cx| p.host.read(cx).layout.visible(side));
        let toggle = |p: &mut Panels| {
            let host = p.host.clone();
            p.cx.update(|_, cx| host.update(cx, |h, cx| h.toggle_dock(side, cx)));
            p.pump();
        };
        let closes = [
            "the toggle shortcut",
            ":Gpui toggle",
            ":Gpui close",
            "widget:hide()",
            "q",
            "Ctrl+W c",
        ];
        for how in closes {
            p.focus_panel("search");
            match how {
                "the toggle shortcut" => toggle(&mut p),
                "q" => p.keys("q"),
                "Ctrl+W c" => p.keys("ctrl-w c"),
                "widget:hide()" => {
                    p.lua("require('neovim_gpui').get_widget('search'):hide()");
                }
                cmd => {
                    p.lua(&format!("vim.cmd('{} {name}')", &cmd[1..]));
                }
            }
            p.wait(&format!("{name}: closed by {how}"), |p| !shown(p));
            assert!(p.in_editor(), "{name}: {how} left the keyboard in the dock");
            assert_eq!(p.mode(), None, "{name}: {how}");
            // Open again, the editor keeping the keyboard.
            toggle(&mut p);
            p.wait(&format!("{name}: open again"), shown);
            assert!(p.in_editor(), "{name}: opening took the keyboard");
        }
        // Closed from the editor: the keyboard stays there.
        toggle(&mut p);
        assert!(!shown(&mut p));
        assert!(p.in_editor(), "{name}: a dock without the keyboard took it");
    }
}

/// Shift+Tab on the rows goes back to the stop before them, and Tab with
/// no list after this one goes to the next stop: Tab never traps the
/// keyboard in a list (#257).
#[gpui::test]
fn tab_and_shift_tab_leave_the_rows(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "rows-tab") else {
        return;
    };
    p.problems_on_the_rows();
    p.keys("shift-tab");
    assert_eq!(
        p.on_toggle().as_deref(),
        Some("file"),
        "Shift+Tab: back to Current file"
    );
    p.keys("tab");
    assert_eq!(p.stop(), Stop::Rows, "Tab: the rows again");
    // Nothing after the list: Tab stays on the rows.
    p.keys("tab");
    assert_eq!(p.stop(), Stop::Rows, "Tab: nothing after the rows");
    p.keys("shift-tab");
    assert_eq!(p.on_toggle().as_deref(), Some("file"), "Shift+Tab again");
}

/// With two lists and a stop after them, Tab on the first list's rows goes
/// to the second list, and Tab on the last list's rows goes on to the next
/// stop rather than round to the first list (#257).
#[gpui::test]
fn tab_past_the_last_list_goes_to_the_next_stop(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "lists-tab") else {
        return;
    };
    p.lua(
        r#"local gui = require('neovim_gpui')
        local first, second = gui.list_model(), gui.list_model()
        first:set({ { key = 'a1', text = 'a one' }, { key = 'a2', text = 'a two' } })
        second:set({ { key = 'b1', text = 'b one' }, { key = 'b2', text = 'b two' } })
        local w = gui.widget({ id = 'lists', title = 'Lists' })
        w:set(gui.col({
          gui.list({ model = first }),
          gui.list({ model = second }),
          gui.checkbox({ label = 'After', checked = false, on_change = function() end }),
        }))
        gui.layout({ right = { 'search', 'lists' } })"#,
    );
    p.wait("the lists panel", |p| {
        let host = p.host.clone();
        p.cx.read(|cx| {
            host.read(cx)
                .widgets
                .get("lists")
                .is_some_and(|w| w.tree.is_some())
        })
    });
    p.focus_panel("lists");
    p.lua("require('neovim_gpui').get_widget('lists'):focus({ list = true })");
    p.wait("the rows", |p| p.stop() == Stop::Rows && p.has_rows());
    // The keyboard's list, by its first row's key.
    let list = |p: &mut Panels| {
        let (dock, host) = (p.dock.clone(), p.host.clone());
        p.cx.read(|cx| {
            let model = dock.read(cx).state.borrow().keyboard_list()?.model;
            let m = host.read(cx).models.trees.get(&model)?;
            Some(m.visible_rows().first()?.key.clone())
        })
    };
    assert_eq!(list(&mut p).as_deref(), Some("a1"), "on the first list");
    p.keys("tab");
    assert_eq!(p.stop(), Stop::Rows, "Tab: the second list's rows");
    assert_eq!(list(&mut p).as_deref(), Some("b1"), "Tab: the second list");
    p.keys("tab");
    assert!(
        matches!(p.stop_element(), Some((Element::Checkbox { .. }, true))),
        "Tab past the last list: the checkbox, not the first list again"
    );
    p.keys("shift-tab");
    assert_eq!(p.stop(), Stop::Rows, "Shift+Tab: back to the rows");
    assert_eq!(list(&mut p).as_deref(), Some("b1"));
    p.keys("shift-tab");
    assert_eq!(p.stop(), Stop::Rows, "Shift+Tab: the first list's rows");
    assert_eq!(list(&mut p).as_deref(), Some("a1"));
}

/// l and Right open a tree's leaf, as in a file tree, but do nothing on
/// a flat list's row, where opening would run a task or restore a state
/// (#302). Enter still opens it.
#[gpui::test]
fn l_opens_only_in_a_tree(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "l-flat") else {
        return;
    };
    p.lua(
        r#"local gui = require('neovim_gpui')
        local flat, tree = gui.list_model(), gui.tree_model()
        flat:set({ { key = 'a1', text = 'a one' }, { key = 'a2', text = 'a two' } })
        tree:set({ { key = 't1', text = 'leaf one' }, { key = 't2', text = 'leaf two' } })
        _G.opened = {}
        local function on_open(args)
          table.insert(_G.opened, args.key)
        end
        local w = gui.widget({ id = 'lists', title = 'Lists' })
        w:set(gui.col({
          gui.list({ model = flat, on_open = on_open }),
          gui.tree({ model = tree, on_open = on_open }),
        }))
        gui.layout({ right = { 'search', 'lists' } })"#,
    );
    p.wait("the lists panel", |p| {
        let host = p.host.clone();
        p.cx.read(|cx| {
            host.read(cx)
                .widgets
                .get("lists")
                .is_some_and(|w| w.tree.is_some())
        })
    });
    p.focus_panel("lists");
    p.lua("require('neovim_gpui').get_widget('lists'):focus({ list = true })");
    p.wait("the rows", |p| p.stop() == Stop::Rows && p.has_rows());
    p.keys("g g l right");
    p.settle(300);
    assert!(
        p.lua_true("#_G.opened == 0"),
        "l and Right opened a flat list's row: {:?}",
        p.lua("return _G.opened")
    );
    p.keys("enter");
    p.wait("Enter opens it", |p| {
        p.lua_true("vim.deep_equal(_G.opened, { 'a1' })")
    });
    p.lua("require('neovim_gpui').get_widget('lists'):focus({ list = true })");
    p.wait("the rows again", |p| p.stop() == Stop::Rows);
    p.keys("g g tab");
    p.keys("l");
    p.wait("l opens a tree's leaf", |p| {
        p.lua_true("vim.deep_equal(_G.opened, { 'a1', 't1' })")
    });
}

/// `n` from a toggle lands on the found row in Normal mode, as Enter in
/// the find field does, so Enter then opens the row (#258).
#[gpui::test]
fn n_from_a_toggle_lands_on_the_rows(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "n-toggle") else {
        return;
    };
    p.problems_on_the_rows();
    p.keys("/");
    p.type_text("beta");
    p.keys("enter");
    assert_eq!(p.stop(), Stop::Rows);
    p.keys("g g k");
    assert_eq!(
        p.on_toggle().as_deref(),
        Some("file"),
        "k onto Current file"
    );
    p.keys("n");
    assert_eq!(p.stop(), Stop::Rows, "n: the rows");
    // N does the same, backwards.
    p.keys("g g k");
    assert_eq!(
        p.on_toggle().as_deref(),
        Some("file"),
        "k onto Current file again"
    );
    p.keys("N");
    assert_eq!(p.stop(), Stop::Rows, "N: the rows");
    p.keys("enter");
    p.wait("the problem opened", |p| {
        p.lua_true("vim.api.nvim_win_get_cursor(0)[1] == 2")
    });
    assert!(
        p.lua_true("not require('gpui.problems')._state().current_file"),
        "Enter didn't press the toggle"
    );
}

/// Ctrl+O `?`, then a click in the dock that closes the key help: Ctrl+O
/// is over, and the click's Normal mode in the dock stays, with no Ctrl+O
/// left over to turn the next key into Insert mode (#259).
#[gpui::test]
fn ctrl_o_ends_when_a_click_closes_its_menu(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "ctrl-o-click") else {
        return;
    };
    p.focus_panel("search");
    p.click_field("query");
    p.keys("ctrl-o ?");
    let dock = p.dock.clone();
    let open = |p: &mut Panels| p.cx.read(|cx| dock.read(cx).state.borrow().menu.is_some());
    assert!(open(&mut p), "? opens the key help");
    let bounds =
        p.cx.read(|cx| p.dock.read(cx).state.borrow().dock_bounds)
            .expect("the dock drawn");
    let empty = bounds.bottom_right() - gpui::point(px(20.), px(20.));
    p.cx.simulate_click(empty, gpui::Modifiers::none());
    p.pump();
    assert!(!open(&mut p), "the click closed the menu");
    assert_eq!(p.mode(), Some(PanelMode::Normal), "the click: Normal mode");
    assert!(p.on_field("query"));
    p.keys("j");
    assert_eq!(p.mode(), Some(PanelMode::Normal), "no Ctrl+O left over");
    assert!(p.on_field("replace"), "j moved on");
}

/// Ctrl+[ in Normal mode goes back to the editor, as Esc does (#260).
#[gpui::test]
fn ctrl_bracket_in_normal_mode_goes_to_the_editor(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "ctrl-bracket") else {
        return;
    };
    p.focus_panel("search");
    p.click_field("query");
    p.keys("ctrl-[");
    assert!(p.on_field("query"));
    assert_eq!(p.mode(), Some(PanelMode::Normal));
    p.keys("ctrl-[");
    assert!(p.in_editor(), "Ctrl+[ in Normal mode: the editor");
    assert_eq!(p.mode(), None);
}

/// Ctrl+[ with a menu open closes it, as Esc does, and the panel keeps
/// the keyboard (#269).
#[gpui::test]
fn ctrl_bracket_closes_a_menu(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "ctrl-bracket-menu") else {
        return;
    };
    p.focus_panel("search");
    p.click_field("query");
    p.keys("escape ?");
    let dock = p.dock.clone();
    let open = |p: &mut Panels| p.cx.read(|cx| dock.read(cx).state.borrow().menu.is_some());
    assert!(open(&mut p), "? opens the key help");
    p.keys("ctrl-[");
    assert!(!open(&mut p), "Ctrl+[ closed the menu");
    assert!(!p.in_editor(), "the panel keeps the keyboard");
    assert!(p.on_field("query"));
    assert_eq!(p.mode(), Some(PanelMode::Normal));
}

/// Ctrl+[ in a log with a selection lets go of it, as Esc does, and the
/// panel keeps the keyboard (#284).
#[gpui::test]
fn ctrl_bracket_clears_a_log_selection(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "ctrl-bracket-log") else {
        return;
    };
    p.lua(
        r#"local gui = require('neovim_gpui')
        local log = gui.log_model()
        log:set('one\ntwo\nthree\n')
        gui.widget({
          id = 'test.log',
          title = 'Output',
          render = function()
            return gui.col({ grow = true, gui.log({ model = log }) })
          end,
        })
        gui.layout({ right = { 'search', 'test.log' } })"#,
    );
    p.focus_panel("test.log");
    let dock = p.dock.clone();
    let host = p.host.clone();
    p.wait("the log", |p| {
        p.cx.read(|cx| !dock.read(cx).state.borrow().logs_drawn.is_empty())
    });
    let (model, clears) = p.cx.read(|cx| {
        let (id, log) = host.read(cx).models.logs.iter().next().unwrap();
        (*id, log.clears)
    });
    let selected = |p: &mut Panels| {
        p.cx.read(|cx| dock.read(cx).state.borrow().log_sel.contains_key(&model))
    };
    // The first two lines, as a drag over them leaves them.
    dock.update(&mut p.cx, |d, _| {
        d.state.borrow_mut().log_sel.insert(
            model,
            crate::elements::LogSelection {
                anchor: (0, 0),
                head: (1, 3),
                dragging: false,
                moved: true,
                clears,
            },
        );
    });
    p.pump();
    assert!(selected(&mut p), "the log has a selection");
    p.keys("ctrl-[");
    assert!(!selected(&mut p), "Ctrl+[ let go of the selection");
    assert!(!p.in_editor(), "the panel keeps the keyboard");
    assert_eq!(p.active(), "test.log");
    p.keys("ctrl-[");
    assert!(p.in_editor(), "then Ctrl+[ goes back to the editor");
}

/// Esc moves the cursor one left, as in Vim, so `cw` after it changes
/// from the character it was after; Ctrl+O doesn't move it (#261).
#[gpui::test]
fn esc_moves_the_cursor_one_left(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "esc-left") else {
        return;
    };
    p.focus_panel("search");
    p.click_field("query");
    p.type_text("foo bar");
    p.keys("left left left");
    assert_eq!(p.cursor("query"), 4, "before b");
    p.keys("ctrl-o");
    assert_eq!(p.cursor("query"), 4, "Ctrl+O leaves the cursor");
    p.keys("l");
    assert!(p.in_field("query"));
    assert_eq!(p.cursor("query"), 5);
    p.keys("left");
    p.keys("escape");
    assert_eq!(p.cursor("query"), 3, "Esc: onto the space");
    p.keys("c w");
    assert_eq!(p.text("query"), "foobar", "cw changes the space");
    p.keys("escape");
    p.keys("0");
    p.keys("i");
    p.keys("escape");
    assert_eq!(p.cursor("query"), 0, "Esc at the start stays");
}

/// Ctrl+O then Shift+F10 on a panel whose rows' menu comes from a Lua
/// `menu` function (Search): the menu arrives a turn later, and its keys
/// go to it, not the query; Ctrl+O ends when it closes (#315).
#[gpui::test]
fn ctrl_o_row_menu_from_lua_takes_the_keyboard(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "ctrl-o-menu-fn") else {
        return;
    };
    p.focus_panel("search");
    p.lua("require('gpui.search').open({ query = 'foo' })");
    p.wait("results", |p| {
        p.lua_true("(function() local s = require('gpui.search')._state(); return s.run ~= nil and s.run.status ~= 'running' and #s.run.files > 0 end)()")
    });
    // Onto the rows, a result selected, then back to the query.
    p.click_field("query");
    p.keys("escape");
    for _ in 0..20 {
        if p.stop() == Stop::Rows {
            break;
        }
        p.keys("j");
    }
    assert_eq!(p.stop(), Stop::Rows, "on the rows");
    p.keys("j");
    p.click_field("query");
    let before = p.text("query");
    p.keys("ctrl-o shift-f10");
    p.settle(300);
    let dock = p.dock.clone();
    let open = |p: &mut Panels| p.cx.read(|cx| dock.read(cx).state.borrow().menu.is_some());
    assert!(open(&mut p), "Shift+F10 opened the row's menu");
    let mode = p.mode();
    p.keys("j");
    assert_eq!(
        p.text("query"),
        before,
        "j went to the menu, not the query (mode was {mode:?})"
    );
    // Esc closes the menu, and that ends Ctrl+O: Insert mode in the query.
    p.keys("escape");
    assert!(!open(&mut p), "Esc closed the menu");
    assert_eq!(p.mode(), Some(PanelMode::Insert), "back to Insert mode");
    assert!(p.on_field("query"));
}

/// Ctrl+O then Shift+F10 on a row whose Lua `menu` function throws: the
/// runtime still answers, with no entries, so Ctrl+O ends and the query
/// is back in Insert mode instead of waiting for a menu that never comes.
#[gpui::test]
fn ctrl_o_row_menu_that_throws_comes_back_to_insert_mode(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "ctrl-o-menu-throws") else {
        return;
    };
    p.lua(
        "local gui = require('neovim_gpui'); local tree = gui.tree
        gui.tree = function(el)
          if type(el.menu) == 'function' then
            el.menu = function() error('boom') end
          end
          return tree(el)
        end",
    );
    p.focus_panel("search");
    p.lua("require('gpui.search').open({ query = 'foo' })");
    p.wait("results", |p| {
        p.lua_true("(function() local s = require('gpui.search')._state(); return s.run ~= nil and s.run.status ~= 'running' and #s.run.files > 0 end)()")
    });
    p.click_field("query");
    p.keys("escape");
    for _ in 0..20 {
        if p.stop() == Stop::Rows {
            break;
        }
        p.keys("j");
    }
    assert_eq!(p.stop(), Stop::Rows, "on the rows");
    p.keys("j");
    p.click_field("query");
    p.keys("ctrl-o shift-f10");
    p.settle(300);
    let dock = p.dock.clone();
    let open = |p: &mut Panels| {
        p.cx.read(|cx| {
            let state = dock.read(cx).state.borrow();
            state.menu.is_some() || state.pending_menu.is_some()
        })
    };
    assert!(!open(&mut p), "no menu, and none on its way");
    assert_eq!(p.mode(), Some(PanelMode::Insert), "back to Insert mode");
    assert!(p.on_field("query"));
}

/// #313 with #295: a failed `:connect` goes back to the same Neovim, whose
/// Lua sets up again and takes the window to show nothing yet. The docks
/// still show their panels, so the window says again what is shown and
/// focused: Search stays visible and focused in Lua.
#[gpui::test]
fn going_back_to_the_same_neovim_tells_lua_what_is_shown_again(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "reattach") else {
        return;
    };
    p.focus_panel("search");
    let state = "(function() local w = require('neovim_gpui').get_widget('search') \
                 return w.visible == true and w.focused == true end)()";
    p.wait("search visible and focused in Lua", |p| p.lua_true(state));

    // The Neovim attaches again: its config hook sets Lua up again (and it
    // hides every widget), then the window hears it attached.
    let info = block_on(p.nvim.get_api_info()).expect("api info");
    block_on(p.nvim.install_config_hook(info.channel_id)).expect("hook");
    assert!(
        p.lua_true("not require('neovim_gpui').get_widget('search').visible"),
        "the new attach starts with nothing shown"
    );
    let host = p.host.clone();
    p.cx.update(|_, cx| host.update(cx, |h, cx| h.attached(cx)));
    p.wait("search visible and focused in Lua again", |p| {
        p.lua_true(state)
    });
}

/// A widget whose own `keys` map `<Esc>` gets Ctrl+[ too, and keeps the
/// keyboard: the dock reads Ctrl+[ as Esc before the widget's keys (#288).
#[gpui::test]
fn ctrl_bracket_reaches_a_widgets_esc_key(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "ctrl-bracket-widget-esc") else {
        return;
    };
    p.lua(
        r#"local gui = require('neovim_gpui')
        vim.g.escs = 0
        gui.widget({
          id = 'test.esc',
          title = 'Esc',
          keys = { ['<Esc>'] = function() vim.g.escs = vim.g.escs + 1 end },
          render = function()
            return gui.col({ grow = true, gui.text('Esc is mine') })
          end,
        })
        gui.layout({ right = { 'search', 'test.esc' } })"#,
    );
    p.focus_panel("test.esc");
    for (key, escs) in [("escape", 1), ("ctrl-[", 2)] {
        p.keys(key);
        p.wait(&format!("{key}: the widget's Esc"), |p| {
            p.lua_true(&format!("vim.g.escs == {escs}"))
        });
        assert!(!p.in_editor(), "{key}: the panel keeps the keyboard");
        assert_eq!(p.active(), "test.esc");
        assert_eq!(p.mode(), Some(PanelMode::Normal), "{key}");
    }
}

/// Ctrl+O and a two-key command: Insert mode comes back after the second
/// key, not the first. `<C-w>l` from the right dock has no dock that way,
/// so the keyboard stays; `g` then Esc is Esc after Ctrl+O, back to
/// Insert mode rather than to the editor (#279).
#[gpui::test]
fn ctrl_o_two_key_commands_come_back_to_insert_mode(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "ctrl-o-two-keys") else {
        return;
    };
    p.focus_panel("search");
    p.click_field("query");
    p.type_text("ab");
    p.keys("ctrl-o ctrl-w");
    assert!(
        !p.in_field("query"),
        "Ctrl+O <C-w>: Normal mode until the direction"
    );
    p.keys("l");
    assert!(
        !p.in_editor(),
        "<C-w>l: no dock that way, the keyboard stays"
    );
    assert!(p.in_field("query"), "<C-w>l: Insert mode in the query");
    assert_eq!(p.mode(), Some(PanelMode::Insert));

    p.keys("ctrl-o g");
    assert!(
        !p.in_field("query"),
        "Ctrl+O g: Normal mode until the next key"
    );
    p.keys("escape");
    assert!(!p.in_editor(), "g Esc: the panel keeps the keyboard");
    assert!(p.in_field("query"), "g Esc: Insert mode in the query");
    assert_eq!(p.mode(), Some(PanelMode::Insert));
    p.type_text("c");
    assert_eq!(p.text("query"), "abc", "typing goes on at the end");
}

/// #295 with #296: going back to the Neovim a failed `:connect` left keeps
/// the docks, and the attach has its Lua send everything again. The re-sent
/// `set`, `layout` and the rest leave the kept docks as the user had them:
/// the selected row, the nodes the user opened and closed, the current
/// item and the active tab, with the workspace's `Host::attached` (#313)
/// after it.
#[gpui::test]
fn kept_docks_survive_the_resend_after_a_failed_connect(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "failed-connect-resend") else {
        return;
    };
    p.lua(
        r#"local gui = require('neovim_gpui')
        _G.tree = gui.tree_model()
        tree:set({
          { key = 'a', text = 'a', children = { { key = 'a1', text = 'a1' }, { key = 'a2', text = 'a2' } } },
          { key = 'b', text = 'b', expanded = true, children = { { key = 'b1', text = 'b1' } } },
          { key = 'c', text = 'c' },
        })
        gui.widget({
          id = 'test.tree',
          title = 'Tree',
          render = function()
            return gui.col({ grow = true, gui.tree({ model = tree }) })
          end,
        })
        gui.layout({ right = { 'search', 'test.tree', 'outline' } })"#,
    );
    p.focus_panel("test.tree");
    p.wait("the tree's rows", |p| p.has_rows());
    p.lua("require('neovim_gpui').get_widget('test.tree'):focus({ list = true })");
    p.wait("the rows", |p| p.stop() == Stop::Rows);
    // Open a, close b, and select a2; c is the current item.
    let selected = |p: &mut Panels| {
        p.lua("return tree:selected()")
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    if selected(&mut p).is_empty() {
        p.keys("j");
    }
    assert_eq!(selected(&mut p), "a");
    p.keys("l j j j h k");
    p.lua("tree:set_current('c')");
    let host = p.host.clone();
    p.wait("the current item", |p| {
        p.cx.read(|cx| {
            host.read(cx)
                .models
                .trees
                .values()
                .any(|m| m.current.as_deref() == Some("c"))
        })
    });
    let model = p.cx.read(|cx| {
        let h = host.read(cx);
        *h.models
            .trees
            .keys()
            .find(|id| {
                h.models.trees[*id]
                    .visible_rows()
                    .iter()
                    .any(|r| r.key == "a1")
            })
            .expect("the tree's model")
    });
    let shown = |p: &mut Panels| {
        p.cx.read(|cx| {
            let h = host.read(cx);
            let m = &h.models.trees[&model];
            let rows: Vec<String> = m.visible_rows().iter().map(|r| r.key.clone()).collect();
            (
                rows,
                h.selection.get(&model).cloned(),
                m.current.clone(),
                h.layout.active(Side::Right).map(str::to_owned),
                h.layout.widgets(Side::Right).len(),
            )
        })
    };
    let before = shown(&mut p);
    assert_eq!(
        before,
        (
            ["a", "a1", "a2", "b", "c"].map(String::from).to_vec(),
            Some("a2".to_owned()),
            Some("c".to_owned()),
            Some("test.tree".to_owned()),
            3,
        ),
        "as the user left it"
    );
    assert!(p.lua_true("tree:selected() == 'a2'"), "Lua was told");

    // Back to the same Neovim: the docks stay (no `reset_session`), and the
    // attach runs the config hook again, whose `_setup` sends it all again.
    let version = |p: &mut Panels| p.cx.read(|cx| host.read(cx).models.trees[&model].version);
    let was = version(&mut p);
    let channel = block_on(p.nvim.get_api_info())
        .expect("api info")
        .channel_id;
    block_on(p.nvim.install_config_hook(channel)).expect("hook");
    // Then the workspace's part on the attach (#313).
    p.cx.update(|_, cx| host.update(cx, |h, cx| h.attached(cx)));
    p.wait("the resend", |p| version(p) > was);
    p.settle(300);
    assert_eq!(shown(&mut p), before, "the same after the resend");
    assert_eq!(p.active(), "test.tree");
    assert_eq!(p.stop(), Stop::Rows, "the keyboard still on the rows");
    assert!(p.lua_true("tree:selected() == 'a2'"), "Lua's selection too");
}

/// #336: `q` closes Problems with the keyboard in it, which runs its
/// `on_blur`. `:Problems` opens and focuses it again in one pass, and Lua
/// hears the keyboard came in (`on_focus`) and, when it leaves, that it
/// left (`on_blur`), which clears the browse's jump flag.
#[gpui::test]
fn reopening_a_closed_panel_by_its_command_reports_focus_again(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "reopen-focus") else {
        return;
    };
    p.problems_on_the_rows();
    let widget = "require('neovim_gpui').get_widget('problems')";
    let marked = "require('gpui.problems')._state().marked";
    p.wait("problems focused in Lua", |p| {
        p.lua_true(&format!("{widget}.focused == true"))
    });
    p.keys("q");
    p.wait("problems hidden and blurred in Lua", |p| {
        p.lua_true(&format!("not {widget}.visible and not {widget}.focused"))
    });

    p.lua("vim.cmd('Problems')");
    p.wait("problems in Normal mode again", |p| {
        p.active() == "problems" && p.mode() == Some(PanelMode::Normal)
    });
    p.wait("problems focused in Lua again", |p| {
        p.lua_true(&format!("{widget}.visible and {widget}.focused == true"))
    });
    p.lua("require('neovim_gpui').get_widget('problems'):focus({ list = true })");
    p.wait("the rows", |p| p.stop() == Stop::Rows);
    // From the file's row to its first problem.
    p.keys("j j");
    p.wait("the browse marked a jump", |p| p.lua_true(marked));

    p.keys("ctrl-w h");
    p.wait("<C-w>h: back to the editor", |p| p.in_editor());
    p.wait("problems blurred in Lua, the jump flag cleared", |p| {
        p.lua_true(&format!("not {widget}.focused and not {marked}"))
    });
}

/// A mapping of more than one key to the app's keys (`<leader>e`, the
/// example in docs/configuration.md) runs from a panel as from the editor
/// (#335). The first key waits for the rest; a key that doesn't go on with
/// it lets the held key through to the panel.
#[gpui::test]
fn leader_mappings_run_from_a_panel(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "leader") else {
        return;
    };
    p.lua(
        r#"vim.g.mapleader = " "
        vim.keymap.set("n", "<leader>e", "<Plug>(gpui-focus-outline)")
        require('neovim_gpui')._shortcuts_changed()"#,
    );
    p.wait("the shortcuts", |p| {
        let host = p.host.clone();
        p.cx.read(|cx| host.read(cx).shortcuts.contains_key("focus-outline"))
    });
    p.focus_panel("search");
    p.keys("space e");
    p.wait("<leader>e", |p| p.active() == "outline");

    // Space and a key the mapping doesn't go on with: both reach the panel
    // (`gt` here, after the held Space).
    p.keys("space g t");
    assert_eq!(p.active(), "registers", "gt after a Space that led nowhere");

    // Space alone goes to the panel once 'timeoutlen' is up.
    p.keys("space");
    let dock = p.dock.clone();
    let held = |p: &mut Panels| p.cx.read(|cx| dock.read(cx).held.len());
    assert_eq!(held(&mut p), 1, "Space waits for the rest of <leader>e");
    p.cx.executor().advance_clock(Duration::from_millis(1100));
    p.pump();
    assert_eq!(held(&mut p), 0, "and goes on after 'timeoutlen'");
    p.keys("g t");
    assert_eq!(p.active(), "agent", "the panel's keys as before");
}

/// With both `?` and `?e` mapped to the app's keys, `?` waits for the `e`,
/// and when 'timeoutlen' runs out, or a key comes that doesn't go on with
/// it, the `?` mapping runs, as in Neovim: the held `?` doesn't go to the
/// panel (whose key help it would open).
#[gpui::test]
fn a_mapping_that_starts_a_longer_one_runs_after_the_wait(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "mapping-prefix") else {
        return;
    };
    p.lua(
        r#"vim.keymap.set("n", "?", "<Plug>(gpui-focus-agent)")
        vim.keymap.set("n", "?e", "<Plug>(gpui-focus-registers)")
        require('neovim_gpui')._shortcuts_changed()"#,
    );
    p.wait("the shortcuts", |p| {
        let host = p.host.clone();
        p.cx.read(|cx| {
            let s = &host.read(cx).shortcuts;
            s.contains_key("focus-agent") && s.contains_key("focus-registers")
        })
    });
    let dock = p.dock.clone();
    let held = |p: &mut Panels| p.cx.read(|cx| dock.read(cx).held.len());
    let menu = |p: &mut Panels| p.cx.read(|cx| dock.read(cx).state.borrow().menu.is_some());

    p.focus_panel("search");
    p.keys("?");
    assert_eq!(held(&mut p), 1, "? waits for ?e");
    p.cx.executor().advance_clock(Duration::from_millis(1100));
    p.pump();
    assert_eq!(held(&mut p), 0, "until 'timeoutlen'");
    assert!(!menu(&mut p), "the held ? isn't the panel's key help");
    p.wait("? after 'timeoutlen'", |p| p.active() == "agent");

    // A key that doesn't go on with ?e: ? runs at once, and the key goes on
    // after it.
    p.focus_panel("search");
    p.keys("? j");
    assert_eq!(held(&mut p), 0, "j doesn't go on with ?e");
    assert!(!menu(&mut p), "the held ? isn't the panel's key help");
    p.wait("?, then j", |p| p.active() == "agent");

    p.focus_panel("search");
    p.keys("? e");
    p.wait("?e", |p| p.active() == "registers");
}

/// A Ctrl+letter mapping to the app's keys runs from a panel, though
/// keytrans() writes it `<C-N>` and the panel `<C-n>`, and so does each of
/// an action's keys, not only the one its tooltip shows (#369).
#[gpui::test]
fn ctrl_and_every_mapping_to_an_action_run_from_a_panel(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "ctrl-mappings") else {
        return;
    };
    p.lua(
        r#"vim.g.mapleader = " "
        vim.keymap.set("n", "<C-n>", "<Plug>(gpui-focus-outline)")
        vim.keymap.set("n", "<leader>e", "<Plug>(gpui-focus-outline)")
        vim.keymap.set("n", "<C-x><C-r>", "<Plug>(gpui-focus-registers)")
        require('neovim_gpui')._shortcuts_changed()"#,
    );
    p.wait("the shortcuts", |p| {
        let host = p.host.clone();
        p.cx.read(|cx| host.read(cx).mapped_keys.len() >= 3)
    });
    p.focus_panel("search");
    p.keys("ctrl-n");
    p.wait("<C-n>", |p| p.active() == "outline");

    p.focus_panel("search");
    p.keys("space e");
    p.wait("<leader>e, the action's other key", |p| {
        p.active() == "outline"
    });

    p.focus_panel("search");
    p.keys("ctrl-x ctrl-r");
    p.wait("<C-x><C-r>", |p| p.active() == "registers");
}

/// The user's window moves from the issue (#375): `<C-h>`, `<C-j>`,
/// `<C-k>` and `<C-l>` mapped to Lua functions that call `gui.wincmd`.
const NAV_MAPPINGS: &str = r#"
    local function nav(dir)
      return function()
        if vim.g.neovim_gpui_running then
          require("neovim_gpui").wincmd(dir)
        else
          vim.cmd.wincmd(dir)
        end
      end
    end
    for _, d in ipairs({ "h", "j", "k", "l" }) do
      vim.keymap.set("n", "<C-" .. d .. ">", nav(d))
    end
    local gui = require("neovim_gpui")
    local focus = gui._focus
    gui._focus = function(id) _G.went_to = id; return focus(id) end
    gui._shortcuts_changed()"#;

impl Panels {
    fn chords_mapped(&mut self, n: usize) {
        self.wait("the mapped chords", |p| {
            let host = p.host.clone();
            p.cx.read(|cx| host.read(cx).mapped_chords.len() >= n)
        });
    }
}

/// A user's own Normal-mode window moves, Lua functions calling
/// `gui.wincmd`, leave a focused panel as its Ctrl+W h/j/k/l do: from the
/// bottom dock up to the editor and across to the side dock, from a field
/// and from the rows (#375).
#[gpui::test]
fn user_window_moves_leave_a_panel(cx: &mut TestAppContext) {
    let Some(mut p) = start_in(cx, "nav-375", Side::Bottom) else {
        return;
    };
    p.lua(
        "require('neovim_gpui').layout({ bottom = { 'search', 'outline', 'registers' }, left = { 'agent' } })",
    );
    p.lua(NAV_MAPPINGS);
    p.chords_mapped(4);

    // From the editor: <C-j> into the bottom dock.
    p.lua("vim.api.nvim_input('<C-j>')");
    p.wait("<C-j> from the editor", |p| {
        p.lua_true("_G.went_to == 'search'") && !p.in_editor()
    });
    p.wait("search in Normal mode", |p| {
        p.mode() == Some(PanelMode::Normal)
    });

    // From the panel: <C-k> up to the editor, as Ctrl+W k.
    p.keys("ctrl-k");
    p.wait("<C-k> from the panel", |p| p.in_editor());

    // <C-h> across to the left dock, as Ctrl+W h.
    p.focus_panel("search");
    p.lua("_G.went_to = nil");
    p.keys("ctrl-h");
    p.wait("<C-h> to the left dock", |p| {
        p.lua_true("_G.went_to == 'agent'")
    });
    p.focus_panel("search");
    p.lua("_G.went_to = nil");
    p.keys("ctrl-w h");
    p.wait("Ctrl+W h, the same", |p| {
        p.lua_true("_G.went_to == 'agent'")
    });

    // From a list's rows.
    p.focus_panel("registers");
    p.lua("require('neovim_gpui').get_widget('registers'):focus({ list = true })");
    p.wait("the rows", |p| p.stop() == Stop::Rows);
    p.keys("ctrl-k");
    p.wait("<C-k> from the rows", |p| p.in_editor());
}

/// From the right dock, the user's `<C-h>` goes back to the editor, and
/// `<C-l>` (nothing that way) leaves the keyboard in the panel, as Ctrl+W
/// h and l do there; the editor's own windows aren't moved through (#375).
#[gpui::test]
fn user_window_moves_from_a_side_dock(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "nav-side-375") else {
        return;
    };
    p.lua("vim.cmd('vsplit')");
    p.lua(NAV_MAPPINGS);
    p.chords_mapped(4);
    p.lua("_G.win = vim.api.nvim_get_current_win()");
    p.focus_panel("outline");
    p.keys("ctrl-l");
    p.settle(100);
    assert!(!p.in_editor(), "<C-l> from the right dock goes nowhere");
    assert_eq!(p.active(), "outline");
    assert!(
        p.lua_true("vim.api.nvim_get_current_win() == _G.win"),
        "no :wincmd l"
    );
    p.keys("ctrl-h");
    p.wait("<C-h> back to the editor", |p| p.in_editor());
    assert!(
        p.lua_true("vim.api.nvim_get_current_win() == _G.win"),
        "no :wincmd h"
    );
}

/// Only the Ctrl and Alt chords the user mapped run from a panel, and the
/// panel's own (Ctrl+N on the rows, Ctrl+D) keep priority over a mapping of
/// them (#375).
#[gpui::test]
fn a_panels_own_chords_win_over_mappings(cx: &mut TestAppContext) {
    let Some(mut p) = start(cx, "own-chords-375") else {
        return;
    };
    p.lua(
        r#"_G.ran = {}
        for _, lhs in ipairs({ "<C-n>", "<C-d>", "<C-s>", "<M-x>" }) do
          vim.keymap.set("n", lhs, function() table.insert(_G.ran, lhs) end)
        end
        require('neovim_gpui')._shortcuts_changed()"#,
    );
    p.chords_mapped(4);
    p.focus_panel("registers");
    p.lua("require('neovim_gpui').get_widget('registers'):focus({ list = true })");
    p.wait("the rows", |p| p.stop() == Stop::Rows);
    p.keys("ctrl-n ctrl-d ctrl-g");
    p.settle(100);
    assert!(
        p.lua_true("#_G.ran == 0"),
        "the panel's chords ran a mapping"
    );
    assert_eq!(p.active(), "registers");
    assert!(!p.in_editor());
    p.keys("ctrl-s");
    p.wait("<C-s> ran", |p| p.lua_true("_G.ran[1] == '<C-s>'"));
    assert!(
        !p.in_editor(),
        "a mapping that doesn't move the keyboard keeps it"
    );
}
