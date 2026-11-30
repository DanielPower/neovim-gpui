//! End-to-end tests against a real `nvim --embed`.
//!
//! Skipped (with a message) when no `nvim` binary is available, so `cargo test`
//! still works on machines without Neovim. CI installs it.

use std::time::{Duration, Instant};

use futures::executor::block_on;
use nvim_ui::redraw::{RedrawEvent, decode_redraw};
use nvim_ui::{MIN_VERSION, Neovim, Notification, SpawnConfig, UiOptions};

fn spawn() -> Option<(Neovim, async_channel::Receiver<Notification>)> {
    // No user config, plugins or swap files: keep the test deterministic.
    let config = SpawnConfig {
        args: ["--clean", "-n"].map(Into::into).to_vec(),
        ..Default::default()
    };
    match Neovim::spawn(&config) {
        Ok(pair) => Some(pair),
        Err(err) => {
            eprintln!("skipping: {err}");
            None
        }
    }
}

/// Collect redraw events until `done` returns true, or panic after a timeout.
fn redraw_until(
    rx: &async_channel::Receiver<Notification>,
    mut done: impl FnMut(&[RedrawEvent]) -> bool,
) -> Vec<RedrawEvent> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut events = Vec::new();
    while Instant::now() < deadline {
        let note = match rx.try_recv() {
            Ok(note) => note,
            Err(async_channel::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            Err(async_channel::TryRecvError::Closed) => panic!("neovim exited early"),
        };
        if note.method == "redraw" {
            events.extend(decode_redraw(&note.params));
            if done(&events) {
                return events;
            }
        }
    }
    panic!("timed out waiting for redraw; got {events:#?}");
}

/// Feed `ui` what Neovim sends for `ms` milliseconds, as the app does: a
/// redraw split over several notifications is applied only once its `flush`
/// arrives (so no check sees it half done), and sideways scrolls Neovim
/// reports are passed on in order.
fn drain(
    rx: &async_channel::Receiver<Notification>,
    ui: &mut nvim_ui::ui::UiState,
    pending: &mut Vec<RedrawEvent>,
    ms: u64,
) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(n) if n.method == "redraw" => {
                pending.extend(decode_redraw(&n.params));
                if let Some(end) = pending.iter().rposition(|e| *e == RedrawEvent::Flush) {
                    let rest = pending.split_off(end + 1);
                    for e in std::mem::replace(pending, rest) {
                        ui.apply(e);
                    }
                }
            }
            Ok(n) if n.method == nvim_ui::SCROLLED_NOTIFICATION => {
                let sc = nvim_ui::decode_scrolled(&n.params).expect("scrolled params");
                assert!(pending.is_empty(), "reported mid-redraw");
                ui.scrolled(sc);
            }
            Ok(n) if n.method == nvim_ui::VIEW_NOTIFICATION => {
                let (win, leftcol, max) = nvim_ui::decode_view(&n.params).expect("view params");
                ui.window_view(win, leftcol, max);
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(2)),
        }
    }
}

#[test]
fn attaches_with_multigrid_and_draws_a_window() {
    let Some((nvim, rx)) = spawn() else { return };

    let info = block_on(nvim.get_api_info()).expect("api info");
    assert!(
        info.version >= MIN_VERSION,
        "neovim {} is too old",
        info.version
    );

    block_on(nvim.ui_attach(40, 10, &UiOptions::default())).expect("ui_attach");
    let events = redraw_until(&rx, |evs| {
        evs.iter().any(|e| matches!(e, RedrawEvent::WinPos { .. }))
            && evs.iter().any(|e| matches!(e, RedrawEvent::Flush))
    });

    // Grid 1 is the global grid, sized to what we asked for.
    assert!(events.contains(&RedrawEvent::GridResize {
        grid: 1,
        width: 40,
        height: 10
    }));

    // With ext_multigrid the first window gets its own grid, placed at the top left
    // and spanning the width (the last rows hold the statusline and cmdline).
    let win_pos = events
        .iter()
        .find_map(|e| match e {
            RedrawEvent::WinPos {
                grid,
                start_row,
                start_col,
                width,
                ..
            } => Some((*grid, *start_row, *start_col, *width)),
            _ => None,
        })
        .unwrap();
    assert!(
        win_pos.0 > 1,
        "window should have its own grid, got {win_pos:?}"
    );
    assert_eq!((win_pos.1, win_pos.2, win_pos.3), (0, 0, 40));

    assert!(
        events
            .iter()
            .any(|e| matches!(e, RedrawEvent::ModeInfoSet { modes, .. } if !modes.is_empty()))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, RedrawEvent::GridCursorGoto { .. }))
    );
}

#[test]
fn typed_text_comes_back_as_grid_lines() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(40, 10, &UiOptions::default())).expect("ui_attach");
    redraw_until(&rx, |evs| {
        evs.iter().any(|e| matches!(e, RedrawEvent::Flush))
    });

    block_on(nvim.input("ihello gpui<Esc>")).expect("input");
    redraw_until(&rx, |evs| {
        evs.iter().any(|e| match e {
            RedrawEvent::GridLine {
                grid,
                row: 0,
                cells,
                ..
            } if *grid > 1 => {
                let text: String = cells
                    .iter()
                    .flat_map(|c| std::iter::repeat_n(c.text.as_str(), c.repeat as usize))
                    .collect();
                text.starts_with("hello gpui")
            }
            _ => false,
        })
    });
}

#[test]
fn resize_reaches_the_global_grid() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(40, 10, &UiOptions::default())).expect("ui_attach");
    redraw_until(&rx, |evs| {
        evs.iter().any(|e| matches!(e, RedrawEvent::Flush))
    });

    block_on(nvim.ui_try_resize(60, 20)).expect("resize");
    redraw_until(&rx, |evs| {
        evs.contains(&RedrawEvent::GridResize {
            grid: 1,
            width: 60,
            height: 20,
        })
    });
}

#[test]
fn ui_state_tracks_a_floating_window() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(80, 20, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    for e in redraw_until(&rx, |evs| {
        evs.iter().any(|e| matches!(e, RedrawEvent::Flush))
    }) {
        ui.apply(e);
    }

    block_on(nvim.command(
        "lua local b = vim.api.nvim_create_buf(false, true) \
         vim.api.nvim_buf_set_lines(b, 0, -1, false, {'hi'}) \
         vim.api.nvim_open_win(b, false, {relative='editor', row=4, col=30, \
           width=10, height=2, border='rounded'})",
    ))
    .expect("open float");
    let events = redraw_until(&rx, |evs| {
        evs.iter()
            .any(|e| matches!(e, RedrawEvent::WinFloatPos { .. }))
            && evs.iter().any(|e| matches!(e, RedrawEvent::Flush))
    });
    for e in events {
        ui.apply(e);
    }

    let (&grid, placement) = ui
        .placements
        .iter()
        .find(|(_, p)| matches!(p, nvim_ui::ui::Placement::Float { .. }))
        .expect("float placement");
    assert_eq!(placement.origin(), (4.0, 30.0));
    let g = &ui.grids[&grid];
    // The border is part of the float's grid.
    assert_eq!((g.width, g.height), (12, 4));
    assert_eq!(g.row_text(0), "╭──────────╮");
    assert_eq!(g.row_text(1), "│hi        │");
    // Floats draw above regular windows (the message grid may still be above them).
    let order: Vec<_> = ui.draw_order().into_iter().map(|(g, _)| g).collect();
    let pos = |id| order.iter().position(|g| *g == id).unwrap();
    assert!(pos(grid) > pos(2), "draw order {order:?}");
}

#[test]
fn ext_ui_events_arrive_and_fold_into_state() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pump = |done: &dyn Fn(&nvim_ui::ui::UiState) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match rx.try_recv() {
                Ok(note) if note.method == "redraw" => {
                    for e in decode_redraw(&note.params) {
                        ui.apply(e);
                    }
                    if done(&ui) {
                        return;
                    }
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        panic!(
            "timed out; state: cmdlines={:?} messages={:?} pum={:?} tabline={:?}",
            ui.cmdlines, ui.messages, ui.popupmenu, ui.tabline
        );
    };
    pump(&|ui| !ui.grids.is_empty());

    // Command line.
    nvim.send_input(":echo 'hi'").unwrap();
    pump(&|ui| {
        ui.active_cmdline().is_some_and(|c| {
            c.firstc == ":" && nvim_ui::redraw::styled_plain(&c.content) == "echo 'hi'"
        })
    });

    // Message.
    nvim.send_input("<CR>").unwrap();
    pump(&|ui| {
        ui.active_cmdline().is_none()
            && ui
                .messages
                .iter()
                .any(|m| nvim_ui::redraw::styled_plain(&m.content) == "hi")
    });

    // Completion menu.
    nvim.send_input("ialpha alpine al<C-n>").unwrap();
    pump(&|ui| ui.popupmenu.as_ref().is_some_and(|p| p.items.len() == 2));
    nvim.send_input("<Esc>").unwrap();
    pump(&|ui| ui.popupmenu.is_none());

    // Tabline.
    nvim.send_input(":tabnew<CR>").unwrap();
    pump(&|ui| ui.tabline.as_ref().is_some_and(|t| t.tabs.len() == 2));
}

#[test]
fn config_hook_reports_disabled_extensions() {
    // `--cmd` runs before VimEnter, like a user's init.lua would.
    let config = SpawnConfig {
        args: [
            "--clean",
            "-n",
            "--cmd",
            "let g:neovim_gpui = {'ext_messages': v:false, 'ext_tabline': v:false, 'other': 1}",
        ]
        .map(Into::into)
        .to_vec(),
        ..Default::default()
    };
    let Ok((nvim, rx)) = Neovim::spawn(&config) else {
        eprintln!("skipping: no nvim");
        return;
    };
    let info = block_on(nvim.get_api_info()).expect("api info");
    block_on(nvim.install_config_hook(info.channel_id)).expect("hook");
    block_on(nvim.ui_attach(40, 10, &UiOptions::default())).expect("ui_attach");

    let deadline = Instant::now() + Duration::from_secs(10);
    let config = loop {
        assert!(Instant::now() < deadline, "no config notification");
        match rx.try_recv() {
            Ok(note) if note.method == nvim_ui::CONFIG_NOTIFICATION => {
                break note.params[0].clone();
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let mut disabled = nvim_ui::config_disabled_extensions(&config);
    disabled.sort();
    assert_eq!(disabled, ["ext_messages", "ext_tabline"]);
    assert_eq!(
        block_on(nvim.exec_lua("return vim.g.neovim_gpui_running", vec![])).unwrap(),
        rmpv::Value::from(1)
    );

    // Turning an extension off after attach works, Neovim reports it, and the
    // command line comes back to the grid.
    block_on(nvim.set_ui_option("ext_messages", false)).expect("set option");
    redraw_until(&rx, |evs| {
        evs.iter().any(|e| {
            matches!(e, RedrawEvent::OptionSet { name, value }
                if name == "ext_messages" && value.as_bool() == Some(false))
        })
    });
    let cmdheight = block_on(nvim.exec_lua("return vim.o.cmdheight", vec![])).unwrap();
    assert_eq!(cmdheight, rmpv::Value::from(1));
}

#[test]
fn scrolling_a_window_starts_a_smooth_scroll() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(40, 10, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let pump = |ui: &mut nvim_ui::ui::UiState| {
        for e in redraw_until(&rx, |evs| {
            evs.iter().any(|e| matches!(e, RedrawEvent::Flush))
        }) {
            ui.apply(e);
        }
    };
    pump(&mut ui);
    block_on(nvim.command("call setline(1, map(range(1, 100), 'string(v:val)'))")).unwrap();
    pump(&mut ui);
    let grid = *ui
        .placements
        .iter()
        .find(|(_, p)| matches!(p, nvim_ui::ui::Placement::Window { .. }))
        .unwrap()
        .0;

    // Deleting a line moves rows, but isn't a scroll.
    nvim.send_input("dd").unwrap();
    pump(&mut ui);
    assert!(!ui.is_scrolling());

    // Scrolling by three lines animates.
    nvim.send_input("3<C-e>").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while ui
        .scroll
        .get(&grid)
        .and_then(|s| s.viewport)
        .map(|v| v.topline)
        != Some(3)
    {
        assert!(Instant::now() < deadline, "never scrolled");
        pump(&mut ui);
    }
    let scroll = &ui.scroll[&grid];
    assert_eq!(scroll.offset, 3.0);
    assert!(scroll.viewport.unwrap().is_scrollable());
    let d = scroll.draw(&ui.grids[&grid]);
    // Before it moves, the top row drawn is the old top line ("2", after `dd`).
    let row = &d.moving[0];
    assert_eq!((row.y, row.text[0].text.as_str()), (0.0, "2"));
}

#[test]
fn scroll_window_scrolls_in_any_mode_and_stops_at_the_ends() {
    let Some((nvim, _rx)) = spawn() else { return };
    block_on(nvim.ui_attach(40, 10, &UiOptions::default())).expect("ui_attach");
    block_on(nvim.command("call setline(1, map(range(1, 30), 'string(v:val)'))")).unwrap();
    let win =
        match block_on(nvim.exec_lua("return vim.api.nvim_get_current_win()", vec![])).unwrap() {
            rmpv::Value::Integer(i) => nvim_ui::redraw::Handle(i.as_i64().unwrap()),
            other => panic!("{other:?}"),
        };
    let topline = || {
        block_on(nvim.exec_lua("return vim.fn.line('w0')", vec![]))
            .unwrap()
            .as_i64()
            .unwrap()
    };

    // At the top, scrolling up does nothing.
    assert_eq!(block_on(nvim.scroll_window(win, -2)).unwrap(), 0);
    assert_eq!(block_on(nvim.scroll_window(win, 3)).unwrap(), 3);
    assert_eq!(topline(), 4);

    // Insert mode stays insert mode.
    block_on(nvim.input("Gi")).unwrap();
    assert_eq!(block_on(nvim.scroll_window(win, -1)).unwrap(), -1);
    let mode = block_on(nvim.exec_lua("return vim.api.nvim_get_mode().mode", vec![])).unwrap();
    assert_eq!(mode.as_str(), Some("i"));

    // At the bottom it stops short.
    let done = block_on(nvim.scroll_window(win, 100)).unwrap();
    assert!(done > 0 && done < 100, "scrolled {done}");
}

/// Start Neovim with `extra` before VimEnter, attach with the config hook, and
/// wait until the hook has run.
fn spawn_with_hook(extra: &str) -> Option<Neovim> {
    let config = SpawnConfig {
        args: ["--clean", "-n", "--cmd", extra].map(Into::into).to_vec(),
        ..Default::default()
    };
    let (nvim, rx) = Neovim::spawn(&config).ok()?;
    let info = block_on(nvim.get_api_info()).expect("api info");
    block_on(nvim.install_config_hook(info.channel_id)).expect("hook");
    block_on(nvim.ui_attach(40, 10, &UiOptions::default())).expect("ui_attach");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "no config notification");
        match rx.try_recv() {
            Ok(note) if note.method == nvim_ui::CONFIG_NOTIFICATION => return Some(nvim),
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn mapping_desc(nvim: &Neovim, lhs: &str, mode: &str) -> String {
    let code = "local lhs, mode = ... local m = vim.fn.maparg(lhs, mode, false, true) \
                return m.desc or m.rhs or ''";
    block_on(nvim.exec_lua(code, vec![lhs.into(), mode.into()]))
        .unwrap()
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[test]
fn default_mappings_fill_unmapped_keys_only() {
    let (paste, zoom) = if cfg!(target_os = "macos") {
        ("<D-v>", "<D-0>")
    } else {
        ("<C-S-v>", "<C-0>")
    };
    // The user's own paste mapping in insert mode wins; the rest get defaults.
    let Some(nvim) = spawn_with_hook(&format!("inoremap {paste} user-paste")) else {
        eprintln!("skipping: no nvim");
        return;
    };
    assert_eq!(mapping_desc(&nvim, paste, "i"), "user-paste");
    assert_eq!(mapping_desc(&nvim, paste, "n"), "neovim-gpui: paste");
    assert_eq!(mapping_desc(&nvim, zoom, "n"), "neovim-gpui: reset zoom");

    let nvim = spawn_with_hook("let g:neovim_gpui = {'default_mappings': v:false}").unwrap();
    assert_eq!(mapping_desc(&nvim, paste, "n"), "");
}

#[test]
fn sideways_scroll_is_reported_before_its_redraw() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(40, 10, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pending = Vec::new();
    block_on(nvim.command(
        "set nowrap number | call setline(1, map(range(1, 20), 'repeat(v:val . \"-abcdefgh \", 12)'))",
    ))
    .unwrap();
    drain(&rx, &mut ui, &mut pending, 300);
    let (&grid, win) = ui
        .scroll
        .iter()
        .find_map(|(g, s)| s.win.map(|w| (g, w)))
        .expect("window");

    let width = ui.grids[&grid].width;
    let request = ui
        .scroll
        .get_mut(&grid)
        .unwrap()
        .nudge_sideways(0.5, true, width);
    assert!(request > 0);
    let (done, textoff) = block_on(nvim.scroll_window_sideways(win, request)).unwrap();
    assert_eq!(done, request);
    assert_eq!(textoff, 4, "number column");
    drain(&rx, &mut ui, &mut pending, 300);
    ui.advance_scroll(1.0);
    let h = &ui.scroll[&grid].h;
    assert!(
        (h.offset - (request as f32 - 0.5)).abs() < 1e-5,
        "offset {}",
        h.offset
    );
    // Nothing waiting: the next nudge asks again only once the lookahead is
    // used up.
    assert!(!h.is_animating());
    assert!(!ui.scroll[&grid].draw(&ui.grids[&grid]).moving.is_empty());
    // `zl` stops at the end of the cursor line, "1-abcdefgh " twelve times.
    assert_eq!(h.view(), Some((request, Some(12 * 11 - 1))));
}

/// The hook keeps the GUI told how far the current window can scroll
/// sideways, so smooth scrolling stops at the edges.
#[test]
fn sideways_limits_follow_the_cursor_line() {
    let config = SpawnConfig {
        args: ["--clean", "-n"].map(Into::into).to_vec(),
        ..Default::default()
    };
    let Ok((nvim, rx)) = Neovim::spawn(&config) else {
        return;
    };
    let info = block_on(nvim.get_api_info()).expect("api info");
    block_on(nvim.install_config_hook(info.channel_id)).expect("hook");
    block_on(nvim.ui_attach(40, 10, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pending = Vec::new();
    block_on(nvim.command("set nowrap | call setline(1, ['short', repeat('x', 80)])")).unwrap();
    drain(&rx, &mut ui, &mut pending, 300);
    let grid = *ui
        .scroll
        .iter()
        .find(|(_, s)| s.win.is_some())
        .expect("window")
        .0;
    assert_eq!(ui.scroll[&grid].h.view(), Some((0, Some(4))));

    block_on(nvim.command("normal! 2G")).unwrap();
    drain(&rx, &mut ui, &mut pending, 300);
    assert_eq!(ui.scroll[&grid].h.view(), Some((0, Some(79))));
}

/// Window borders are told apart by layout, not highlight: with
/// `laststatus=3` the border between stacked windows is a `WinSeparator` row,
/// and it still has to drag up and down.
#[test]
fn borders_between_windows_know_their_direction() {
    use nvim_ui::ui::Border;
    for laststatus in [2, 3] {
        let Some((nvim, rx)) = spawn() else { return };
        block_on(nvim.ui_attach(40, 10, &UiOptions::default())).expect("ui_attach");
        let mut ui = nvim_ui::ui::UiState::default();
        let mut pending = Vec::new();
        drain(&rx, &mut ui, &mut pending, 300);
        // Left column split in two, one window on the right:
        //   rows 0-3 left top, row 4 border, rows 5-7 left bottom, col 20 border.
        block_on(nvim.input(&format!(
            ":set laststatus={laststatus}<CR>:vsplit<CR>:split<CR>"
        )))
        .unwrap();
        drain(&rx, &mut ui, &mut pending, 800);
        assert_eq!(
            ui.border_at(0, 20),
            Some(Border::Vertical),
            "ls={laststatus}"
        );
        assert_eq!(
            ui.border_at(7, 20),
            Some(Border::Vertical),
            "ls={laststatus}"
        );
        assert_eq!(
            ui.border_at(4, 0),
            Some(Border::Horizontal),
            "ls={laststatus}"
        );
        assert_eq!(
            ui.border_at(4, 19),
            Some(Border::Horizontal),
            "ls={laststatus}"
        );
        assert_eq!(
            ui.border_at(4, 25),
            None,
            "ls={laststatus}: inside a window"
        );
        assert_eq!(ui.border_at(0, 5), None, "ls={laststatus}: inside a window");
        // The bottom statusline resizes the command line, not a split.
        for row in 8..10 {
            assert_eq!(ui.border_at(row, 5), None, "ls={laststatus} row {row}");
        }
    }
}
