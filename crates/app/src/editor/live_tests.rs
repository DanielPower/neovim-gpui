//! The editor against a real `nvim --embed`, run as the app runs it: its
//! notifications go through [`super::run`], `:connect` included, and the
//! window draws its frames. Mouse input goes in through the editor's own
//! handlers, and what reached Neovim is read back from Neovim. Skipped
//! when there's no `nvim`.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::executor::block_on;
use gpui::{
    AppContext as _, Context, Entity, IntoElement, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, NavigationDirection, ParentElement as _, Pixels, Point, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use nvim_ui::ui::GLOBAL_GRID;
use nvim_ui::{Neovim, SpawnConfig};
use rmpv::Value;

use super::{Editor, Prestart, default_metrics, start_neovim};
use crate::last_size::FirstWindow;

/// The window: the editor with its floating layer over it, as the
/// workspace has them, or nothing while `shown` is off. Hidden, the editor
/// draws no frame, as when the window holds the last Neovim's frame on
/// screen (a layout hold) after the next one has attached.
struct Root {
    editor: Entity<Editor>,
    shown: Rc<Cell<bool>>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let root = div().relative().size_full();
        if self.shown.get() {
            root.child(self.editor.clone())
                .child(super::floating_layer(&self.editor))
        } else {
            root
        }
    }
}

pub(super) struct Live {
    pub editor: Entity<Editor>,
    pub cx: VisualTestContext,
    shown: Rc<Cell<bool>>,
    /// Holds the first Neovim's attach back until dropped.
    release: Option<async_channel::Sender<()>>,
    dir: PathBuf,
    /// Neovim servers started for `:connect`.
    servers: Vec<std::process::Child>,
}

impl Drop for Live {
    fn drop(&mut self) {
        for server in &mut self.servers {
            let _ = server.kill();
            let _ = server.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Neovim's arguments: no config, and an empty 'guifont' from the start,
/// as a config that doesn't set one leaves it. The editor resolves that
/// before Neovim says (#201).
const ARGS: [&str; 4] = ["--clean", "-n", "--cmd", "set guifont="];

fn config(extra: &[&str]) -> SpawnConfig {
    SpawnConfig {
        args: ARGS.iter().chain(extra).map(|a| (*a).into()).collect(),
        ..Default::default()
    }
}

/// Start Neovim, run `setup` (Lua) in it, and open a window whose editor
/// takes it over. With `hold`, the editor doesn't hear that Neovim has
/// attached until [`Live::release`]: until then it draws frames for a
/// Neovim that hasn't.
pub(super) fn start(cx: &mut TestAppContext, name: &str, setup: &str, hold: bool) -> Option<Live> {
    start_with(cx, name, setup, hold, &[], (80, 24))
}

/// [`start`], with more arguments for Neovim, attached at `grid` (columns,
/// rows).
pub(super) fn start_with(
    cx: &mut TestAppContext,
    name: &str,
    setup: &str,
    hold: bool,
    args: &[&str],
    grid: (u64, u64),
) -> Option<Live> {
    // Neovim's replies and notifications wake the editor's tasks from the
    // RPC reader's thread.
    cx.executor().allow_parking();
    let dir = std::env::temp_dir().join(format!("nvg-live-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let started = match block_on(start_neovim(config(args), grid, None, || async {})) {
        Ok(started) => started,
        Err(err) => {
            eprintln!("skipping: {}", err.message);
            return None;
        }
    };
    block_on(started.nvim.exec_lua(setup, Vec::new())).expect("setup");
    let (release, released) = async_channel::bounded::<()>(1);
    let task = cx.background_executor.spawn(async move {
        // Closed (dropped) or sent: either lets it go.
        let _ = released.recv().await;
        Ok(started)
    });
    let shown = Rc::new(Cell::new(true));
    let spawn_config = config(args);
    let window = cx.add_window({
        let shown = shown.clone();
        move |window, cx| {
            let (default_font, metrics) = default_metrics(&[], window.text_system());
            let prestart = Prestart {
                default_font,
                metrics,
                fonts_fresh: true,
                size: grid,
                attach: None,
                first_window: FirstWindow::new(None, window.viewport_size()),
                task,
            };
            let editor = cx.new(|cx| {
                let mut editor = Editor::new(
                    spawn_config,
                    size(px(0.), px(0.)),
                    Some(prestart),
                    window,
                    cx,
                );
                // Not the first window: nothing to wait for or keep.
                editor.first_window = None;
                editor
            });
            Root { editor, shown }
        }
    });
    let editor = window
        .root(cx)
        .unwrap()
        .read_with(cx, |r, _| r.editor.clone());
    let mut live = Live {
        editor,
        cx: VisualTestContext::from_window(window.into(), cx),
        shown,
        release: Some(release),
        dir,
        servers: Vec::new(),
    };
    if !hold {
        live.release();
        live.wait("the first frame", |e| {
            e.session.drawn && window_box(e).is_some()
        });
    }
    Some(live)
}

/// The first text window's grid in the last frame: its grid id and where
/// its cell (row 1, column 2) is, in window coordinates.
pub(super) fn window_box(editor: &Editor) -> Option<(u64, Point<Pixels>)> {
    let origin = editor.bounds.get().map_or(Point::default(), |b| b.origin);
    editor
        .grid_boxes
        .iter()
        .find(|b| b.grid != GLOBAL_GRID && b.scale.is_none())
        .map(|b| {
            let at = b.origin + point(b.cell_width * 2.5, b.cell_height * 1.5) + origin;
            (b.grid, at)
        })
}

impl Live {
    /// Let the first Neovim's attach through (see [`start`]).
    pub fn release(&mut self) {
        self.release.take();
    }

    /// Show or hide the editor (see [`Root`]).
    pub fn show(&mut self, shown: bool) {
        self.shown.set(shown);
        self.pump();
    }

    /// One round: a frame, and whatever Neovim sent meanwhile.
    pub fn pump(&mut self) {
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
    }

    /// Pump until `done`, for up to ten seconds.
    pub fn wait(&mut self, what: &str, mut done: impl FnMut(&Editor) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.pump();
            if self.cx.read(|cx| done(self.editor.read(cx))) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Pump for a while, for what Neovim does in its own time.
    pub fn settle(&mut self, ms: u64) {
        let deadline = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < deadline {
            self.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The Neovim the editor is attached to now.
    pub fn nvim(&mut self) -> Arc<Neovim> {
        self.cx
            .read(|cx| self.editor.read(cx).nvim())
            .expect("a Neovim")
    }

    /// Run Lua in the Neovim the editor has now.
    pub fn lua(&mut self, code: &str) -> Value {
        let nvim = self.nvim();
        block_on(nvim.exec_lua(code, Vec::new())).expect(code)
    }

    /// Pump until `code` (Lua) returns `want` in the editor's Neovim.
    pub fn wait_lua(&mut self, code: &str, want: impl Into<Value>) {
        let want = want.into();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.pump();
            let got = self.lua(code);
            if got == want {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {code} to be {want}: it is {got}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Update the editor.
    pub fn update<R>(
        &mut self,
        f: impl FnOnce(&mut Editor, &mut Window, &mut Context<Editor>) -> R,
    ) -> R {
        let editor = self.editor.clone();
        self.cx
            .update(|window, cx| editor.update(cx, |e, cx| f(e, window, cx)))
    }

    /// Read the editor.
    pub fn read<R>(&mut self, f: impl FnOnce(&Editor) -> R) -> R {
        self.cx.read(|cx| f(self.editor.read(cx)))
    }

    /// `:connect` the editor's Neovim to a new Neovim server that has run
    /// `setup` (Lua), and wait until the editor has attached to it.
    pub fn connect(&mut self, setup: &str) {
        let n = self.servers.len();
        let addr = self.dir.join(format!("server{n}.sock"));
        let server = std::process::Command::new(SpawnConfig::default().program)
            .args(ARGS)
            .args(["--headless", "--listen"])
            .arg(&addr)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("start a Neovim server");
        self.servers.push(server);
        let deadline = Instant::now() + Duration::from_secs(10);
        let setup_client = loop {
            if let Ok((client, _rx)) = Neovim::connect(addr.to_str().unwrap()) {
                break client;
            }
            assert!(Instant::now() < deadline, "the server didn't listen");
            std::thread::sleep(Duration::from_millis(10));
        };
        block_on(setup_client.exec_lua(setup, Vec::new())).expect("server setup");
        drop(setup_client);
        let old = self.nvim();
        old.send_input(&format!("<Cmd>connect {}<CR>", addr.display()))
            .unwrap();
        self.wait("the editor to attach to the server", |e| {
            e.session.attached && e.nvim.as_ref().is_some_and(|n| !Arc::ptr_eq(n, &old))
        });
    }
}

/// A button pressed at `at` (window coordinates).
pub(super) fn down(button: MouseButton, at: Point<Pixels>) -> MouseDownEvent {
    MouseDownEvent {
        button,
        position: at,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    }
}

/// A button let go at `at`.
pub(super) fn up(button: MouseButton, at: Point<Pixels>) -> MouseUpEvent {
    MouseUpEvent {
        button,
        position: at,
        modifiers: Modifiers::default(),
        click_count: 1,
    }
}

/// The pointer moved to `at`, with `pressed` held.
pub(super) fn moved(at: Point<Pixels>, pressed: Option<MouseButton>) -> MouseMoveEvent {
    MouseMoveEvent {
        position: at,
        pressed_button: pressed,
        modifiers: Modifiers::default(),
    }
}

/// Lua counting each mouse key it maps in `g:<name>`.
fn counting(keys: &[(&str, &str)]) -> String {
    let mut lua = String::from("vim.o.mouse = 'a'\n");
    for (key, name) in keys {
        lua.push_str(&format!(
            "vim.g.{name} = 0\nvim.keymap.set('n', '{key}', function() vim.g.{name} = vim.g.{name} + 1 end)\n"
        ));
    }
    lua
}

/// Counts each font report the runtime is sent (`require('neovim_gpui')._font`,
/// which `:checkhealth neovim_gpui` reads) in `_G.font_reports`. In a
/// server the editor hasn't attached to yet, the runtime comes with the
/// attach: counting starts as it's loaded.
const COUNT_FONT_REPORTS: &str = r#"
_G.font_reports = {}
local function count(m)
  return setmetatable(m, {
    __newindex = function(t, k, v)
      if k == '_font' then table.insert(_G.font_reports, v) else rawset(t, k, v) end
    end,
  })
end
if package.preload['neovim_gpui'] then
  count(require('neovim_gpui'))
else
  setmetatable(package.preload, {
    __newindex = function(t, k, v)
      if k == 'neovim_gpui' then
        rawset(t, k, function(...) return count(v(...)) end)
      else
        rawset(t, k, v)
      end
    end,
  })
end
"#;

/// Grid `grid`'s window, at scroll serial `serial`.
fn scrolled(grid: u64, serial: u64) -> HashMap<u64, nvim_ui::scroll::WindowScroll> {
    let mut scroll = nvim_ui::scroll::WindowScroll::default();
    scroll.serial = serial;
    HashMap::from([(grid, scroll)])
}

const BACK: MouseButton = MouseButton::Navigate(NavigationDirection::Back);

/// #189, #190/#198: `:connect` (and `:restart`) start the editor afresh for
/// the next Neovim ([`Editor::new_session`]). What the last one's frame
/// hit-tests, a drag or held side button, the menu bounds and pointer
/// cell last sent, and the per-Neovim parts of sizing, messages and the
/// font list go with it.
#[gpui::test]
fn a_connect_forgets_what_the_last_neovim_left(cx: &mut TestAppContext) {
    let Some(mut live) = start(cx, "forgets", "", false) else {
        return;
    };
    let (grid, _) = live.read(window_box).unwrap();
    // The last Neovim's state, as its frames and input left it.
    let hit = gpui::Bounds::new(point(px(0.), px(0.)), size(px(40.), px(20.)));
    live.update(|e, _, _| {
        assert!(!e.grid_boxes.is_empty());
        e.tab_hits = vec![(hit, crate::renderer::TabHit::New)];
        e.tab_hover = Some(crate::renderer::TabHit::New);
        let held = super::MouseDrag {
            button: "left",
            grid,
            last_cell: (1, 2),
        };
        e.drag = Some(held);
        e.side_button = Some(super::MouseDrag {
            button: "x1",
            ..held
        });
        e.pum_bounds = Some(nvim_ui::PumBounds {
            width: 10,
            height: 3,
            row: 1,
            col: 1,
        });
        e.last_move_cell = Some((grid, 1, 2));
        e.messages.set_hits(vec![(hit, Some(1))]);
        assert!(e.sizing.external(9, (10, 3), |_| true).is_some());
        e.font_refresh.should_refresh("Missing Mono:h12", true);
        e.scrolling.bars.opacity(&scrolled(9, 5), Instant::now());
    });
    // The next Neovim attaches; its first frame isn't drawn yet.
    live.show(false);
    live.connect("");
    let center = hit.center();
    live.update(|e, _, _| {
        assert!(!e.session.drawn, "no frame of the new Neovim's yet");
        assert!(e.grid_boxes.is_empty(), "the last frame's grid boxes");
        assert!(e.tab_hits.is_empty(), "the last frame's tab hits");
        assert_eq!(e.tab_hover, None);
        assert!(e.drag.is_none(), "a drag in the last Neovim");
        assert!(
            e.side_button.is_none(),
            "a side button held in the last Neovim"
        );
        assert_eq!(e.pum_bounds, None, "sent to the last Neovim");
        assert_eq!(e.last_move_cell, None, "reported to the last Neovim");
        assert_eq!(
            e.messages.click(center, &mut e.session.ui),
            None,
            "the last frame's messages"
        );
        assert!(
            e.sizing.external(9, (10, 3), |_| true).is_some(),
            "a reused external grid id is sized again"
        );
        assert!(
            e.font_refresh.should_refresh("Missing Mono:h12", true),
            "a guifont is checked again"
        );
        let shown = e.scrolling.bars.opacity(&scrolled(9, 6), Instant::now());
        assert!(
            shown.alpha.is_empty(),
            "a reused grid id's scroll serial is new, not a scroll"
        );
    });
}

/// #190/#198: after `:connect`, a click on the last Neovim's frame, still
/// on screen while the next one hasn't drawn its own, reaches neither.
/// Once the new Neovim's frame is drawn, clicks reach it.
#[gpui::test]
fn the_mouse_waits_for_the_new_neovims_own_frame(cx: &mut TestAppContext) {
    let clicks = counting(&[("<LeftMouse>", "clicks")]);
    let Some(mut live) = start(cx, "mouse-gate", &clicks, false) else {
        return;
    };
    let (grid, at) = live.read(window_box).unwrap();
    live.show(false);
    live.connect(&clicks);
    live.wait("the new Neovim's mouse and window", |e| {
        e.session.ui.mouse_enabled && e.session.ui.grids.contains_key(&grid)
    });
    live.update(|e, window, cx| {
        assert!(!e.session.drawn, "no frame of the new Neovim's yet");
        // On the editor's grid, and on a grid a dock draws.
        e.mouse_down(&down(MouseButton::Left, at), window, cx);
        e.mouse_up(&up(MouseButton::Left, at), window, cx);
        e.grid_mouse_down(&down(MouseButton::Left, at), grid, (1, 2), window, cx);
        e.grid_mouse_up(&up(MouseButton::Left, at), grid, (1, 2));
    });
    live.settle(300);
    assert_eq!(live.lua("return vim.g.clicks"), Value::from(0));

    live.show(true);
    live.wait("the new Neovim's frame", |e| {
        e.session.drawn && window_box(e).is_some()
    });
    let (_, at) = live.read(window_box).unwrap();
    live.update(|e, window, cx| {
        e.mouse_down(&down(MouseButton::Left, at), window, cx);
        e.mouse_up(&up(MouseButton::Left, at), window, cx);
    });
    live.wait_lua("return vim.g.clicks", 1);
    live.settle(200);
    assert_eq!(
        live.lua("return vim.g.clicks"),
        Value::from(1),
        "only that one"
    );
}

/// #190/#198: a drag, or a side button held, in the last Neovim ends with
/// it: moving and letting go after `:connect` sends the new one no drag
/// and no release for a press it never had.
#[gpui::test]
fn a_drag_in_the_last_neovim_doesnt_reach_the_next(cx: &mut TestAppContext) {
    let keys = counting(&[
        ("<LeftDrag>", "drags"),
        ("<LeftRelease>", "releases"),
        ("<X1Release>", "x1_releases"),
    ]);
    let Some(mut live) = start(cx, "drag", &keys, false) else {
        return;
    };
    let (_, at) = live.read(window_box).unwrap();
    live.update(|e, window, cx| {
        e.mouse_down(&down(MouseButton::Left, at), window, cx);
        e.mouse_down(&down(BACK, at), window, cx);
        assert!(e.drag.is_some() && e.side_button.is_some());
    });
    live.connect(&keys);
    live.wait("the new Neovim's frame", |e| {
        e.session.drawn && e.session.ui.mouse_enabled && window_box(e).is_some()
    });
    let (_, at) = live.read(window_box).unwrap();
    let further = at + point(px(40.), px(0.));
    live.update(|e, window, cx| {
        e.mouse_move(&moved(further, Some(MouseButton::Left)), window, cx);
        e.mouse_up(&up(MouseButton::Left, further), window, cx);
        e.mouse_up(&up(BACK, at), window, cx);
    });
    live.settle(300);
    assert_eq!(
        live.lua("return { vim.g.drags, vim.g.releases, vim.g.x1_releases }"),
        Value::Array(vec![0.into(), 0.into(), 0.into()])
    );

    // A drag of its own reaches it.
    live.update(|e, window, cx| {
        e.mouse_down(&down(MouseButton::Left, at), window, cx);
        e.mouse_move(&moved(further, Some(MouseButton::Left)), window, cx);
        e.mouse_up(&up(MouseButton::Left, further), window, cx);
        e.mouse_down(&down(BACK, at), window, cx);
        e.mouse_up(&up(BACK, at), window, cx);
    });
    let counts = "return { vim.g.drags, vim.g.releases, vim.g.x1_releases }";
    let ones = Value::Array(vec![1.into(), 1.into(), 1.into()]);
    live.wait_lua(counts, ones.clone());
    live.settle(200);
    assert_eq!(live.lua(counts), ones, "only those");
}

/// #189: with 'mousemoveevent', the pointer's cell is reported to the
/// next Neovim too, though the last one was told the same cell.
#[gpui::test]
fn the_next_neovim_hears_where_the_pointer_is(cx: &mut TestAppContext) {
    let keys = format!(
        "vim.o.mousemoveevent = true\n{}",
        counting(&[("<MouseMove>", "moves")])
    );
    let Some(mut live) = start(cx, "move", &keys, false) else {
        return;
    };
    live.wait("'mousemoveevent'", |e| {
        e.session.ui.option_bool("mousemoveevent") == Some(true)
    });
    let (_, at) = live.read(window_box).unwrap();
    live.update(|e, window, cx| e.mouse_move(&moved(at, None), window, cx));
    live.wait_lua("return vim.g.moves", 1);

    live.connect(&keys);
    live.wait("the new Neovim's frame", |e| {
        e.session.drawn
            && e.session.ui.option_bool("mousemoveevent") == Some(true)
            && window_box(e).is_some()
    });
    let (_, again) = live.read(window_box).unwrap();
    assert_eq!(again, at, "the same cell");
    live.update(|e, window, cx| e.mouse_move(&moved(at, None), window, cx));
    live.wait_lua("return vim.g.moves", 1);
    live.settle(200);
    assert_eq!(live.lua("return vim.g.moves"), Value::from(1), "once");
}

/// #201/#214: the editor draws (and resolves the font) before Neovim has
/// attached, when the font report for `:checkhealth neovim_gpui` can't go.
/// It goes once Neovim has attached, and only once.
#[gpui::test]
fn the_font_report_goes_once_neovim_has_attached(cx: &mut TestAppContext) {
    let Some(mut live) = start(cx, "font-report", COUNT_FONT_REPORTS, true) else {
        return;
    };
    live.settle(100);
    live.read(|e| {
        assert!(e.last_frame.is_some(), "frames before attaching");
        assert!(!e.session.attached);
    });
    live.release();
    live.wait("the first frame", |e| e.session.drawn && e.session.attached);
    live.wait_lua("return #_G.font_reports", 1);
    live.settle(300);
    assert_eq!(live.lua("return #_G.font_reports"), Value::from(1), "once");
    let using = live.lua("return _G.font_reports[1].using");
    assert!(using.as_str().is_some_and(|s| !s.is_empty()), "{using}");
    assert_eq!(
        live.lua("return _G.font_reports[1].guifont"),
        Value::from("")
    );

    // `:connect`: the next Neovim gets one too, once.
    live.connect(COUNT_FONT_REPORTS);
    live.wait_lua("return #_G.font_reports", 1);
    live.settle(300);
    assert_eq!(live.lua("return #_G.font_reports"), Value::from(1), "once");
}

/// #195/#208: a wheel the user mapped goes to Neovim as wheel events, so
/// the mapping runs, rather than scrolling the window smoothly.
#[gpui::test]
fn a_mapped_wheel_runs_the_mapping(cx: &mut TestAppContext) {
    let setup = "vim.g.wheel = 0\nvim.fn.setline(1, vim.fn.range(1, 100))";
    let Some(mut live) = start(cx, "wheel", setup, false) else {
        return;
    };
    // Leaving the command line tells the GUI at once.
    live.nvim()
        .send_input(":nnoremap <lt>ScrollWheelDown> <lt>Cmd>let g:wheel += 1<lt>CR><CR>")
        .unwrap();
    live.wait("the mapped wheel and the window", |e| {
        e.session.ui.wheel_maps.contains("down", "")
            && window_box(e).is_some_and(|(grid, _)| {
                e.session
                    .ui
                    .scroll
                    .get(&grid)
                    .is_some_and(|s| s.win.is_some())
            })
    });
    let (at, cell_height) = live.read(|e| {
        let (grid, at) = window_box(e).unwrap();
        let b = e.grid_boxes.iter().find(|b| b.grid == grid).unwrap();
        (at, b.cell_height)
    });
    // One notch down (three rows and a bit).
    let event = gpui::ScrollEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), -cell_height * 3.5)),
        ..Default::default()
    };
    live.update(|e, window, cx| e.scroll(&event, window, cx));
    live.wait_lua("return vim.g.wheel", 1);
    live.settle(200);
    assert_eq!(live.lua("return vim.g.wheel"), Value::from(1), "one notch");
    assert_eq!(
        live.lua("return vim.fn.line('w0')"),
        Value::from(1),
        "the mapping ran instead of a scroll"
    );
}

/// #253/#254: a mouse menu entry past the rows of Neovim's menu grid is
/// picked with the keys that move Neovim's menu to it, not a click on a
/// row that isn't there.
#[gpui::test]
fn a_mouse_menu_entry_past_the_grid_is_picked(cx: &mut TestAppContext) {
    let setup = r#"
vim.o.mouse = 'a'
vim.o.mousemodel = 'popup_setpos'
for i = 1, 60 do
  vim.cmd(('amenu PopUp.Item%d :let g:picked = "%d"<CR>'):format(i, i))
end
"#;
    let Some(mut live) = start(cx, "mouse-menu", setup, false) else {
        return;
    };
    let (_, at) = live.read(window_box).unwrap();
    live.update(|e, window, cx| e.mouse_down(&down(MouseButton::Right, at), window, cx));
    live.wait("the mouse menu", |e| {
        e.session
            .ui
            .mouse_menu()
            .is_some_and(|m| m.items.len() > 60)
    });
    let (index, item) = live.update(|e, _, _| {
        let menu = e.open_mouse_menu().expect("open");
        assert!(menu.rows < menu.items.len(), "entries past the grid");
        (menu.rows, menu.items[menu.rows].clone().expect("an entry"))
    });
    live.update(|e, _, cx| {
        e.pick_mouse_menu(index);
        cx.notify();
    });
    live.wait("the menu to close", |e| e.session.ui.mouse_menu().is_none());
    let want = item.strip_prefix("Item").expect("one of ours");
    live.wait_lua("return vim.g.picked", want);
}

/// #194/#200: a side button pressed and let go during a left drag leaves
/// the drag alone: it goes on, and ends, in Neovim.
#[gpui::test]
fn a_side_button_during_a_drag_leaves_the_drag(cx: &mut TestAppContext) {
    let keys = counting(&[
        ("<LeftDrag>", "drags"),
        ("<LeftRelease>", "releases"),
        ("<X1Mouse>", "x1"),
        ("<X1Release>", "x1_releases"),
    ]);
    let Some(mut live) = start(cx, "side-drag", &keys, false) else {
        return;
    };
    let (_, at) = live.read(window_box).unwrap();
    let further = at + point(px(40.), px(0.));
    live.update(|e, window, cx| {
        e.mouse_down(&down(MouseButton::Left, at), window, cx);
        e.mouse_down(&down(BACK, at), window, cx);
        e.mouse_up(&up(BACK, at), window, cx);
        e.mouse_move(&moved(further, Some(MouseButton::Left)), window, cx);
        e.mouse_up(&up(MouseButton::Left, further), window, cx);
    });
    let counts = "return { vim.g.x1, vim.g.x1_releases, vim.g.drags, vim.g.releases }";
    let ones = Value::Array(vec![1.into(), 1.into(), 1.into(), 1.into()]);
    live.wait_lua(counts, ones.clone());
    live.settle(200);
    assert_eq!(live.lua(counts), ones);
}

/// #194/#200: the floating layer over the buffer tab strips takes the
/// mouse where a float covers a strip, side buttons included: a back
/// button pressed and let go there, as the window delivers it, reaches
/// `<X1Mouse>` and `<X1Release>`.
#[gpui::test]
fn a_side_button_over_a_float_on_a_tab_strip_reaches_neovim(cx: &mut TestAppContext) {
    let keys = counting(&[("<X1Mouse>", "x1"), ("<X1Release>", "x1_releases")]);
    let Some(mut live) = start(cx, "side-strip", &keys, false) else {
        return;
    };
    // A float a row above the window: in its tab strip.
    live.lua(
        "local buf = vim.api.nvim_create_buf(false, true)
         vim.api.nvim_buf_set_lines(buf, 0, -1, false, { 'over the strip', '' })
         vim.api.nvim_open_win(buf, false, {
           relative = 'win', row = -1, col = 4, width = 20, height = 2,
         })",
    );
    live.wait("a float over the tab strip", |e| {
        e.last_frame
            .as_ref()
            .is_some_and(|f| !f.strip_covers.is_empty())
    });
    let cover = live.read(|e| {
        let origin = e.bounds.get().map_or(Point::default(), |b| b.origin);
        e.last_frame.as_ref().unwrap().strip_covers[0] + origin
    });
    let at = cover.center();
    live.cx.simulate_event(down(BACK, at));
    live.cx.simulate_event(up(BACK, at));
    let counts = "return { vim.g.x1, vim.g.x1_releases }";
    let ones = Value::Array(vec![1.into(), 1.into()]);
    live.wait_lua(counts, ones.clone());
    live.settle(200);
    assert_eq!(live.lua(counts), ones);
}

/// A session saved in a 160-column window, two windows side by side.
fn session_at_160_columns(dir: &std::path::Path) -> Option<PathBuf> {
    let session = dir.join("s.vim");
    let made = std::process::Command::new(SpawnConfig::default().program)
        .args(["--clean", "--headless", "-n"])
        .args(["-c", "set columns=160 lines=40", "-c", "vsplit", "-c"])
        .arg(format!("mksession! {}", session.display()))
        .args(["-c", "qa!"])
        .status();
    match made {
        Ok(status) if status.success() && session.exists() => Some(session),
        other => {
            eprintln!("skipping: couldn't make a session with nvim: {other:?}");
            None
        }
    }
}

/// #184/#252: Neovim tells the editor it loaded a session as it started
/// (`GuiNotification::SessionLoaded`), so the first resize to the window's
/// size keeps the session's windows in proportion, rather than giving the
/// rightmost one every new column.
#[gpui::test]
fn a_session_keeps_its_proportions_at_the_windows_size(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("nvg-session-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let Some(session) = session_at_160_columns(&dir) else {
        return;
    };
    let args = ["-S", session.to_str().unwrap()];
    // Started at 60 columns, in a window with room for more.
    let Some(mut live) = start_with(cx, "session", "", false, &args, (60, 20)) else {
        return;
    };
    let columns = "return vim.o.columns";
    live.wait("the window's size", |e| {
        e.sizing.requested().0 > 100 && e.sizing.settled(Some(e.sizing.requested()))
    });
    let wanted = live.read(|e| e.sizing.requested().0 as i64);
    live.wait_lua(columns, wanted);
    let widths = live.lua("return { vim.fn.winwidth(1), vim.fn.winwidth(2) }");
    let widths: Vec<i64> = widths
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_i64().unwrap())
        .collect();
    // Both near half, as saved: not the rightmost taking every new column.
    assert!(
        widths.iter().all(|w| w * 10 >= wanted * 4),
        "{widths:?} in {wanted} columns"
    );
    std::fs::remove_dir_all(&dir).ok();
}
