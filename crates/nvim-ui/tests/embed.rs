//! End-to-end tests against a real `nvim --embed`.
//!
//! Skipped (with a message) when no `nvim` binary is available, so `cargo test`
//! still works on machines without Neovim. CI installs it.

use std::time::{Duration, Instant};

use futures::executor::block_on;
use nvim_ui::redraw::RedrawEvent;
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
            events.extend(note.redraw);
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
                pending.extend(n.redraw);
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
            Ok(n) if n.method == nvim_ui::POPUP_MENU_NOTIFICATION => {
                let Ok(nvim_ui::GuiNotification::PopupMenu { entries, border }) =
                    nvim_ui::GuiNotification::decode(&n.method, n.params)
                else {
                    panic!("popup menu params");
                };
                ui.set_popup_menu(entries, &border);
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
fn winblend_and_pumblend_reach_the_ui() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(80, 20, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pending = Vec::new();
    drain(&rx, &mut ui, &mut pending, 300);

    // lazy.nvim's backdrop: a full-screen float, black, 'winblend' 60.
    block_on(nvim.command(
        "lua vim.api.nvim_set_hl(0, 'Backdrop', {bg = '#000000'}) \
         local b = vim.api.nvim_create_buf(false, true) \
         local w = vim.api.nvim_open_win(b, false, {relative='editor', row=0, col=0, \
           width=80, height=19, style='minimal', zindex=40}) \
         vim.wo[w].winhighlight = 'Normal:Backdrop' \
         vim.wo[w].winblend = 60 \
         vim.o.pumblend = 30",
    ))
    .expect("open backdrop");
    let deadline = Instant::now() + Duration::from_secs(10);
    let grid = loop {
        drain(&rx, &mut ui, &mut pending, 50);
        let float = ui
            .placements
            .iter()
            .find(|(_, p)| matches!(p, nvim_ui::ui::Placement::Float { .. }))
            .map(|(&g, _)| g);
        if let Some(g) = float
            && ui.option_i64("pumblend") == Some(30)
            && ui.grids[&g].cell(0, 0).is_some_and(|c| ui.blend(c.hl) > 0)
        {
            break g;
        }
        assert!(Instant::now() < deadline, "no blended float");
    };
    // Every cell carries the blend and the backdrop's black.
    let g = &ui.grids[&grid];
    for row in g.rows() {
        for cell in row {
            assert_eq!(ui.blend(cell.hl), 60);
            assert_eq!(ui.colors(cell.hl).bg, 0x000000);
        }
    }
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
                    for e in note.redraw {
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
            && ui.messages.iter().any(|m| {
                nvim_ui::redraw::styled_plain(&m.content) == "hi"
                    // Typed on the command line, so it stays until the
                    // next key; the same from a plugin times out.
                    && m.stays_until_key()
            })
    });
    nvim.notify_lua(
        "vim.api.nvim_echo({ { 'from a plugin' } }, false, {})",
        vec![],
    )
    .unwrap();
    pump(&|ui| {
        ui.messages.iter().any(|m| {
            nvim_ui::redraw::styled_plain(&m.content) == "from a plugin" && !m.stays_until_key()
        })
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

/// A fresh Neovim sends its config on VimEnter, after all of startup
/// (`-c` commands run last, after the user's config), so its `guifont` is
/// set by then: the window waits for it, at a first start and after a
/// `:restart` alike (#176).
#[test]
fn a_fresh_neovim_sends_its_config_after_vim_enter() {
    let config = SpawnConfig {
        args: [
            "--clean",
            "-n",
            "--cmd",
            "let g:neovim_gpui = {}",
            "-c",
            "let g:neovim_gpui.late = 1",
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
    let params = loop {
        assert!(Instant::now() < deadline, "no config notification");
        match rx.try_recv() {
            Ok(note) if note.method == nvim_ui::CONFIG_NOTIFICATION => break note.params,
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let late = params.first().and_then(|config| {
        config
            .as_map()?
            .iter()
            .find(|(k, _)| k.as_str() == Some("late"))
            .map(|(_, v)| v.clone())
    });
    assert_eq!(late, Some(rmpv::Value::from(1)), "{params:?}");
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
    let params = loop {
        assert!(Instant::now() < deadline, "no config notification");
        match rx.try_recv() {
            Ok(note) if note.method == nvim_ui::CONFIG_NOTIFICATION => {
                break note.params;
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let mut disabled = nvim_ui::config_disabled_extensions(&params);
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
fn extensions_are_off_before_plugins_check_them() {
    // noice.nvim (on lazy.nvim's VeryLazy, scheduled from UIEnter) refuses to
    // work when nvim_list_uis() shows a GUI with ext_cmdline, ext_popupmenu or
    // ext_messages. Record what a plugin there would see.
    let config = SpawnConfig {
        args: [
            "--clean",
            "-n",
            "--cmd",
            "let g:neovim_gpui = {'ext_cmdline': v:false, 'ext_popupmenu': v:false, 'ext_messages': v:false}",
            "--cmd",
            "autocmd UIEnter * ++once lua vim.schedule(function() vim.g.seen = vim.api.nvim_list_uis() end)",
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

    // Do what the app does with the config, while Neovim waits for it.
    let deadline = Instant::now() + Duration::from_secs(10);
    let params = loop {
        assert!(Instant::now() < deadline, "no config notification");
        match rx.try_recv() {
            Ok(note) if note.method == nvim_ui::CONFIG_NOTIFICATION => {
                break note.params;
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    std::thread::sleep(Duration::from_millis(50)); // As the app might take.
    for name in nvim_ui::config_disabled_extensions(&params) {
        block_on(nvim.set_ui_option(&name, false)).expect("set option");
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    let seen = loop {
        assert!(Instant::now() < deadline, "UIEnter never ran");
        let seen = block_on(nvim.exec_lua("return vim.g.seen", vec![])).unwrap();
        if !seen.is_nil() {
            break seen;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let ui = &seen.as_array().expect("a list of UIs")[0];
    for name in ["ext_cmdline", "ext_popupmenu", "ext_messages"] {
        let value = ui
            .as_map()
            .and_then(|m| m.iter().find(|(k, _)| k.as_str() == Some(name)))
            .map(|(_, v)| v.clone());
        assert_eq!(value, Some(rmpv::Value::from(false)), "{name} at VeryLazy");
    }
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

/// Like [`spawn_with_hook`], but keeps the notification stream and attaches
/// at 80x24 so floats have room.
fn spawn_hooked(extra: &str) -> Option<(Neovim, async_channel::Receiver<Notification>)> {
    let config = SpawnConfig {
        args: ["--clean", "-n", "--cmd", extra].map(Into::into).to_vec(),
        ..Default::default()
    };
    let (nvim, rx) = Neovim::spawn(&config).ok()?;
    let info = block_on(nvim.get_api_info()).expect("api info");
    block_on(nvim.install_config_hook(info.channel_id)).expect("hook");
    block_on(nvim.ui_attach(80, 24, &UiOptions::default())).expect("ui_attach");
    Some((nvim, rx))
}

/// Apply redraws (at flush) and hover notifications to `ui` for `ms`
/// milliseconds, returning the hover notifications seen.
fn drain_hovers(
    rx: &async_channel::Receiver<Notification>,
    ui: &mut nvim_ui::ui::UiState,
    ms: u64,
) -> Vec<(nvim_ui::redraw::Handle, f32)> {
    let deadline = Instant::now() + Duration::from_millis(ms);
    let mut pending = Vec::new();
    let mut hovers = Vec::new();
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(n) if n.method == "redraw" => {
                pending.extend(n.redraw);
                if let Some(end) = pending.iter().rposition(|e| *e == RedrawEvent::Flush) {
                    let rest = pending.split_off(end + 1);
                    for e in std::mem::replace(&mut pending, rest) {
                        ui.apply(e);
                    }
                }
            }
            Ok(n) if n.method == nvim_ui::HOVER_NOTIFICATION => {
                let hover = nvim_ui::decode_hover(&n.params).expect("hover params");
                // Before the redraw that shows it, so it's never drawn large.
                assert!(pending.is_empty(), "hover reported mid-redraw");
                ui.hover_wins.insert(hover.0, hover.1);
                hovers.push(hover);
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    hovers
}

fn float_grid(ui: &nvim_ui::ui::UiState, win: nvim_ui::redraw::Handle) -> Option<u64> {
    ui.placements.iter().find_map(|(grid, p)| match p {
        nvim_ui::ui::Placement::Float { win: w, .. } if *w == win => Some(*grid),
        _ => None,
    })
}

fn lua(nvim: &Neovim, code: &str) -> rmpv::Value {
    block_on(nvim.exec_lua(code, vec![])).expect("lua")
}

#[test]
fn hover_floats_are_reported_and_lose_their_border() {
    // A user config that wraps open_floating_preview to add a border, as
    // many do: the GUI's frame replaces it.
    let user = "lua local o = vim.lsp.util.open_floating_preview \
        vim.lsp.util.open_floating_preview = function(c, s, opts, ...) \
        opts = opts or {} opts.border = 'rounded' return o(c, s, opts, ...) end";
    let Some((nvim, rx)) = spawn_hooked(user) else {
        eprintln!("skipping: no nvim");
        return;
    };
    let mut ui = nvim_ui::ui::UiState::new();
    drain_hovers(&rx, &mut ui, 300);

    let win = lua(
        &nvim,
        "local _, win = vim.lsp.util.open_floating_preview(\
           {'# Title', '', 'Some `code` and text.'}, 'markdown', {}) return win",
    );
    let hovers = drain_hovers(&rx, &mut ui, 300);
    assert_eq!(hovers.len(), 1, "one hover notification: {hovers:?}");
    let (hwin, scale) = hovers[0];
    assert_eq!(rmpv::Value::from(hwin.0), win);
    assert_eq!(scale, 0.85);
    let border = lua(
        &nvim,
        &format!(
            "return vim.inspect(vim.api.nvim_win_get_config({}).border)",
            hwin.0
        ),
    );
    assert!(
        matches!(border.as_str(), Some("nil") | Some(r#""none""#)),
        "border should be off, got {border}"
    );
    let grid = float_grid(&ui, hwin).expect("float placed");
    assert_eq!(ui.hover_scale(grid), Some(0.85));

    // Moving the cursor closes it, and the GUI forgets it.
    lua(
        &nvim,
        "vim.api.nvim_buf_set_lines(0, 0, -1, false, {'a', 'b'})",
    );
    drain_hovers(&rx, &mut ui, 100);
    let win2 = lua(
        &nvim,
        "local _, win = vim.lsp.util.open_floating_preview({'x'}, 'markdown', {}) return win",
    );
    drain_hovers(&rx, &mut ui, 200);
    assert!(float_grid(&ui, hwin).is_none(), "old hover closed");
    lua(&nvim, &format!("vim.api.nvim_win_close({win2}, true)"));
    drain_hovers(&rx, &mut ui, 200);
    assert!(
        ui.hover_wins.is_empty(),
        "closed hovers forgotten: {:?}",
        ui.hover_wins
    );

    // Diagnostics floats go through it too.
    lua(
        &nvim,
        "local ns = vim.api.nvim_create_namespace('t') \
         vim.diagnostic.set(ns, 0, {{lnum = 0, col = 0, message = 'oops', severity = 1}}) \
         vim.diagnostic.open_float()",
    );
    let hovers = drain_hovers(&rx, &mut ui, 300);
    assert_eq!(hovers.len(), 1, "diagnostic float reported");

    // A plain float isn't a hover.
    lua(
        &nvim,
        "vim.api.nvim_open_win(vim.api.nvim_create_buf(false, true), false, \
         {relative = 'editor', row = 1, col = 1, width = 10, height = 2})",
    );
    assert!(drain_hovers(&rx, &mut ui, 200).is_empty());
}

#[test]
fn hover_styling_follows_g_neovim_gpui() {
    let Some((nvim, rx)) = spawn_hooked("let g:neovim_gpui = {'hover': {'font_scale': 0.7}}")
    else {
        eprintln!("skipping: no nvim");
        return;
    };
    let mut ui = nvim_ui::ui::UiState::new();
    drain_hovers(&rx, &mut ui, 300);
    let open = "vim.lsp.util.open_floating_preview({'doc'}, 'markdown', {border = 'single'})";
    lua(&nvim, open);
    let hovers = drain_hovers(&rx, &mut ui, 300);
    assert_eq!(hovers.iter().map(|h| h.1).collect::<Vec<_>>(), [0.7]);

    // Turned off (read each time, so it can change at runtime): Neovim draws
    // it as before, border and all.
    lua(&nvim, "vim.g.neovim_gpui = {hover = false}");
    let win = lua(
        &nvim,
        "local _, win = vim.lsp.util.open_floating_preview({'doc'}, 'markdown', \
         {border = 'single'}) return win",
    );
    assert!(drain_hovers(&rx, &mut ui, 300).is_empty());
    let border = lua(
        &nvim,
        &format!("return vim.api.nvim_win_get_config({win}).border[1]"),
    );
    assert_eq!(border.as_str(), Some("┌"));
}

#[test]
fn completion_docs_float_beside_the_reported_menu() {
    let Some((nvim, rx)) = spawn_hooked("set completeopt=menuone,noselect,popup") else {
        eprintln!("skipping: no nvim");
        return;
    };
    let mut ui = nvim_ui::ui::UiState::new();
    drain_hovers(&rx, &mut ui, 300);
    lua(
        &nvim,
        "function _G.C() vim.fn.complete(vim.fn.col('.'), { \
           {word = 'alpha', info = 'Alpha docs\\n\\nMore about `alpha`.'}, \
           {word = 'beta'} }) return '' end \
         vim.keymap.set('i', '<F5>', '<C-r>=v:lua.C()<CR>')",
    );
    block_on(nvim.input("i<F5><C-n>")).expect("input");
    drain_hovers(&rx, &mut ui, 200);
    assert!(ui.popupmenu.is_some(), "menu shown");
    // Nothing until the GUI says where the menu is.
    let docs = "local w for _, x in ipairs(vim.api.nvim_list_wins()) do \
                  if vim.api.nvim_win_get_config(x).relative ~= '' then w = x end end \
                if not w then return '' end \
                local c = vim.api.nvim_win_get_config(w) \
                return table.concat({c.anchor, c.row, c.col, c.width, \
                  vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(w), 0, 1, false)[1]}, ' ')";
    let menu = |width, height, row, col| nvim_ui::PumBounds {
        width,
        height,
        row,
        col,
    };
    nvim.pum_set_bounds(menu(20, 3, 1, 0)).expect("bounds");
    let hovers = drain_hovers(&rx, &mut ui, 300);
    assert_eq!(hovers.len(), 1, "docs float drawn like hover docs");
    assert_eq!(lua(&nvim, docs).as_str(), Some("NW 1 20 19 Alpha docs"));
    let pos = lua(&nvim, "return vim.inspect(vim.fn.pum_getpos())");
    assert!(
        pos.as_str().unwrap_or("").contains("width = 20"),
        "pum_getpos reports the bounds: {pos}"
    );

    // No room on the right: it goes on the left, ending at the menu.
    nvim.pum_set_bounds(menu(20, 3, 1, 60)).expect("bounds");
    drain_hovers(&rx, &mut ui, 300);
    assert_eq!(lua(&nvim, docs).as_str(), Some("NE 1 60 19 Alpha docs"));

    // An item without docs hides it.
    block_on(nvim.input("<C-n>")).expect("input");
    drain_hovers(&rx, &mut ui, 300);
    assert_eq!(lua(&nvim, docs).as_str(), Some(""));
}

#[test]
fn leaving_a_completion_clears_the_mode_message() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pending = Vec::new();
    drain(&rx, &mut ui, &mut pending, 300);
    // One completion that finds matches, one that finds none.
    for keys in ["ialpha alpine al<C-n>", "o xyzq<C-n>"] {
        nvim.send_input(keys).unwrap();
        drain(&rx, &mut ui, &mut pending, 300);
        assert!(!ui.showmode.is_empty(), "insert mode shows its mode");
        nvim.send_input("<Esc>").unwrap();
        drain(&rx, &mut ui, &mut pending, 300);
        assert_eq!(ui.mode, "normal");
        assert!(
            ui.showmode.is_empty(),
            "stale mode message: {:?}",
            ui.showmode
        );
    }
}

/// The pid of the Neovim `nvim` is attached to.
#[cfg(target_os = "linux")]
fn pid_of(nvim: &Neovim) -> u64 {
    block_on(nvim.exec_lua("return vim.fn.getpid()", vec![]))
        .unwrap()
        .as_u64()
        .unwrap()
}

#[cfg(target_os = "linux")]
fn process_alive(pid: u64) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
        && !std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .unwrap_or_default()
            .contains(") Z ")
}

#[cfg(target_os = "linux")]
#[test]
fn restart_hands_over_to_a_server_we_can_attach_to() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    drain(&rx, &mut nvim_ui::ui::UiState::new(), &mut Vec::new(), 200);
    let old_pid = pid_of(&nvim);
    nvim.send_input(":restart<CR>").unwrap();
    // Neovim says where the new server listens, then closes our channel.
    let events = redraw_until(&rx, |e| {
        e.iter().any(|e| matches!(e, RedrawEvent::Restart { .. }))
    });
    let addr = events
        .iter()
        .find_map(|e| match e {
            RedrawEvent::Restart { listen_addr } => Some(listen_addr.clone()),
            _ => None,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !rx.is_closed() && rx.recv_blocking().is_ok() && Instant::now() < deadline {}

    let (new, rx2) = Neovim::connect(&addr).expect("connect");
    new.own_server().unwrap();
    let info = block_on(new.get_api_info()).expect("api info");
    assert!(info.version >= MIN_VERSION);
    block_on(new.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    redraw_until(&rx2, |e| {
        e.iter().any(|e| matches!(e, RedrawEvent::GridLine { .. }))
    });
    // v:startreason is newer than 0.12.2: check it where Neovim has it.
    let reason = block_on(new.exec_lua("return vim.v.startreason", vec![])).unwrap();
    if !reason.is_nil() {
        assert_eq!(reason.as_str(), Some("restart"));
    }
    let new_pid = pid_of(&new);
    assert_ne!(new_pid, old_pid);
    assert!(!process_alive(old_pid), "the old Neovim exits");

    // Letting go of it stops it, like an embedded Neovim.
    drop(new);
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_alive(new_pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !process_alive(new_pid),
        "the restarted Neovim is left running"
    );
}

#[cfg(unix)]
#[test]
fn attaching_to_a_running_server_still_sends_the_config() {
    let Some(mut server) = listen("connect", &[]) else {
        return;
    };
    let addr = server.1.clone();
    let (nvim, rx) = Neovim::connect(addr.to_str().unwrap()).expect("connect");
    let info = block_on(nvim.get_api_info()).unwrap();
    // Startup is long over: the hook can't wait for VimEnter.
    block_on(nvim.install_config_hook(info.channel_id)).unwrap();
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).unwrap();
    // It has entered (v:vim_did_enter), so the config comes at once
    // rather than on a VimEnter that already fired.
    assert_eq!(
        block_on(nvim.exec_lua("return vim.v.vim_did_enter", vec![])).unwrap(),
        rmpv::Value::from(1)
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got = (false, false);
    while Instant::now() < deadline && got != (true, true) {
        match rx.try_recv() {
            Ok(n) if n.method == nvim_ui::CONFIG_NOTIFICATION => got.0 = true,
            Ok(n) if n.method == nvim_ui::STATE_NOTIFICATION => got.1 = true,
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    assert_eq!(got, (true, true), "config and buffer state arrive");
    // Not ours: closing the window detaches, and the server keeps running.
    assert!(nvim.is_shared());
    nvim.ui_detach().unwrap();
    let (other, _orx) = Neovim::connect(addr.to_str().unwrap()).expect("reconnect");
    let deadline = Instant::now() + Duration::from_secs(5);
    let uis = loop {
        let uis = block_on(other.exec_lua("return #vim.api.nvim_list_uis()", vec![])).unwrap();
        if uis == rmpv::Value::from(0) || Instant::now() > deadline {
            break uis;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(uis, rmpv::Value::from(0), "detached");
    drop(other);
    drop(nvim);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        matches!(server.0.try_wait(), Ok(None)),
        "the server keeps running"
    );
}

/// The temp folder with symlinks resolved, as Neovim reports paths in it
/// (on macOS it's under /var, a link to /private/var).
fn temp_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir();
    dir.canonicalize().unwrap_or(dir)
}

#[test]
fn mouse_menu_is_read_from_its_grid_and_answered_with_a_click() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pending = Vec::new();
    let mut pump = |ui: &mut nvim_ui::ui::UiState, done: &dyn Fn(&nvim_ui::ui::UiState) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            drain(&rx, ui, &mut pending, 20);
            if done(ui) {
                return;
            }
        }
        panic!("timed out; mouse menu: {:?}", ui.mouse_menu());
    };
    pump(&mut ui, &|ui| ui.grids.contains_key(&2));
    block_on(nvim.command("set mousemodel=popup_setpos")).expect("mousemodel");

    // A right click shows Neovim's default PopUp menu, which it draws itself.
    nvim.send_mouse("right", "press", "", 2, 3, 5).unwrap();
    pump(&mut ui, &|ui| {
        ui.mouse_menu().is_some_and(|m| m.items.len() > 3)
    });
    let menu = ui.mouse_menu().unwrap();
    let items: Vec<_> = menu.items.iter().map(|i| i.as_deref()).collect();
    assert_eq!(
        items,
        [
            Some("Inspect"),
            None,
            Some("Paste"),
            Some("Select All"),
            None,
            Some("How-to disable mouse")
        ]
    );
    // The completion menu stays external.
    assert!(ui.popupmenu.is_none());

    // Clicking an entry's row runs it and closes the menu.
    nvim.send_mouse("left", "press", "", menu.grid, 3, 0)
        .unwrap();
    pump(&mut ui, &|ui| {
        ui.mouse_menu().is_none() && ui.mode == "visual"
    });

    // A menu shown again is a new one.
    nvim.send_input("<Esc>").unwrap();
    nvim.send_mouse("right", "press", "", 2, 3, 5).unwrap();
    pump(&mut ui, &|ui| ui.mouse_menu().is_some());
    assert_ne!(ui.mouse_menu().unwrap().serial, menu.serial);
    nvim.send_input("<Esc>").unwrap();
    pump(&mut ui, &|ui| ui.mouse_menu().is_none());
}

/// A `PopUp` menu longer than the screen (#253): Neovim's grid shows only
/// its first entries and never scrolls, so the config hook sends them all
/// as Neovim is about to show it, and one past the grid is picked with a
/// move onto the grid and keys, past mappings of the keys Neovim's menu
/// reads. A short menu has nothing past its grid.
#[test]
fn long_mouse_menu_entries_past_the_grid_can_be_picked() {
    let Some((nvim, rx)) = spawn() else { return };
    let info = block_on(nvim.get_api_info()).expect("api info");
    block_on(nvim.install_config_hook(info.channel_id)).expect("hook");
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pending = Vec::new();
    let mut pump = |ui: &mut nvim_ui::ui::UiState, done: &dyn Fn(&nvim_ui::ui::UiState) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            drain(&rx, ui, &mut pending, 20);
            if done(ui) {
                return;
            }
        }
        panic!("timed out; mouse menu: {:?}", ui.mouse_menu());
    };
    pump(&mut ui, &|ui| ui.grids.contains_key(&2));
    block_on(nvim.command("set mousemodel=popup_setpos")).expect("mousemodel");
    let picked = || {
        let v = block_on(nvim.exec_lua("return vim.g.picked", Vec::new())).expect("picked");
        v.as_str().map(str::to_string)
    };

    // The default menu fits.
    nvim.send_mouse("right", "press", "", 2, 3, 5).unwrap();
    pump(&mut ui, &|ui| {
        ui.mouse_menu().is_some_and(|m| m.items.len() > 3)
    });
    let menu = ui.mouse_menu().unwrap();
    assert_eq!(menu.rows, menu.items.len());
    nvim.send_input("<Esc>").unwrap();
    pump(&mut ui, &|ui| ui.mouse_menu().is_none());

    block_on(nvim.command(
        "for i in range(1, 60) | exe 'amenu PopUp.Item'.i.' :let g:picked = \"'.i.'\"<CR>' | endfor",
    ))
    .expect("amenu");
    block_on(nvim.command("amenu disable PopUp.Item2")).expect("disable");
    block_on(nvim.command("amenu PopUp.-sep60- <Nop>")).expect("separator");
    block_on(nvim.command("amenu PopUp.Last :let g:picked = 'last'<CR>")).expect("last");
    // Mapped as a user might: the picking keys must get past these.
    for map in [
        "nnoremap <CR> <Nop>",
        "nnoremap <Down> <Nop>",
        "nnoremap j <Nop>",
    ] {
        block_on(nvim.command(map)).expect("map");
    }

    macro_rules! open {
        () => {{
            nvim.send_mouse("right", "press", "", 2, 3, 5).unwrap();
            pump(&mut ui, &|ui| {
                ui.mouse_menu().is_some_and(|m| m.items.len() > 3)
            });
            ui.mouse_menu().unwrap()
        }};
    }
    macro_rules! pick {
        ($menu:expr, $index:expr) => {{
            nvim.send_mouse("move", "", "", $menu.grid, $menu.top, 0)
                .unwrap();
            nvim.send_input(&$menu.pick_keys($index)).unwrap();
            pump(&mut ui, &|ui| ui.mouse_menu().is_none());
        }};
    }

    let menu = open!();
    assert!(menu.rows < 15, "{:?}", menu.items);
    let names: Vec<_> = menu.items.iter().map(|i| i.as_deref()).collect();
    assert_eq!(names.len(), 6 + 59 + 2, "{names:?}");
    assert_eq!(names[6], Some("Item1"));
    assert_eq!(names[7], Some("Item3"), "disabled entries are left out");
    assert_eq!(names[names.len() - 2], None);
    assert_eq!(names[names.len() - 1], Some("Last"));

    // The last entry, as End and Enter pick it.
    pick!(menu, menu.items.len() - 1);
    assert_eq!(picked().as_deref(), Some("last"));

    // The first one past the grid.
    let menu = open!();
    let item = menu.items[menu.rows].clone().unwrap();
    pick!(menu, menu.rows);
    assert_eq!(picked().map(|n| format!("Item{n}")), Some(item));

    // One on the grid is still a click on its row.
    let menu = open!();
    let row = menu.rows - 1;
    let item = menu.items[row].clone().unwrap();
    nvim.send_mouse("left", "press", "", menu.grid, row as u64, 0)
        .unwrap();
    pump(&mut ui, &|ui| ui.mouse_menu().is_none());
    assert_eq!(picked().map(|n| format!("Item{n}")), Some(item));
}

/// With `'pumborder'` set, Neovim draws the border into its menu's grid
/// (#272): the entries are read from inside it, still line up with those
/// past the grid (#253, #254), and a click or a pick lands on the entry.
#[test]
fn mouse_menu_with_pumborder_reads_inside_the_border() {
    let Some((nvim, rx)) = spawn() else { return };
    let info = block_on(nvim.get_api_info()).expect("api info");
    block_on(nvim.install_config_hook(info.channel_id)).expect("hook");
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pending = Vec::new();
    let mut pump = |ui: &mut nvim_ui::ui::UiState, done: &dyn Fn(&nvim_ui::ui::UiState) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            drain(&rx, ui, &mut pending, 20);
            if done(ui) {
                return;
            }
        }
        panic!("timed out; mouse menu: {:?}", ui.mouse_menu());
    };
    pump(&mut ui, &|ui| ui.grids.contains_key(&2));
    if block_on(nvim.command("set pumborder=rounded")).is_err() {
        return; // Neovim before 0.12 has no 'pumborder'.
    }
    block_on(nvim.command("set mousemodel=popup_setpos")).expect("mousemodel");
    let picked = || {
        let v = block_on(nvim.exec_lua("return vim.g.picked", Vec::new())).expect("picked");
        v.as_str().map(str::to_string)
    };
    macro_rules! open {
        () => {{
            nvim.send_mouse("right", "press", "", 2, 3, 5).unwrap();
            pump(&mut ui, &|ui| {
                ui.mouse_menu().is_some_and(|m| m.items.len() > 3)
            });
            ui.mouse_menu().unwrap()
        }};
    }

    let default = [
        Some("Inspect"),
        None,
        Some("Paste"),
        Some("Select All"),
        None,
        Some("How-to disable mouse"),
    ];
    for border in ["rounded", "shadow"] {
        block_on(nvim.command(&format!("set pumborder={border}"))).expect("pumborder");
        let menu = open!();
        let items: Vec<_> = menu.items.iter().map(|i| i.as_deref()).collect();
        assert_eq!(items, default, "{border}");
        assert_eq!(menu.rows, default.len(), "{border}");
        assert_eq!(menu.top, u64::from(border == "rounded"), "{border}");
        nvim.send_input("<Esc>").unwrap();
        pump(&mut ui, &|ui| ui.mouse_menu().is_none());
    }
    block_on(nvim.command("set pumborder=rounded")).expect("pumborder");

    // A click on an entry's row runs that entry: Select All.
    let menu = open!();
    nvim.send_mouse("left", "press", "", menu.grid, menu.top + 3, 0)
        .unwrap();
    pump(&mut ui, &|ui| {
        ui.mouse_menu().is_none() && ui.mode == "visual"
    });
    nvim.send_input("<Esc>").unwrap();

    // Entries past the grid follow the rows inside the border.
    block_on(nvim.command(
        "for i in range(1, 60) | exe 'amenu PopUp.Item'.i.' :let g:picked = \"'.i.'\"<CR>' | endfor",
    ))
    .expect("amenu");
    block_on(nvim.command("amenu PopUp.Last :let g:picked = 'last'<CR>")).expect("last");
    let menu = open!();
    assert!(menu.rows < 15, "{:?}", menu.items);
    assert_eq!(menu.items.len(), 6 + 60 + 1, "{:?}", menu.items);
    assert_eq!(menu.items[6].as_deref(), Some("Item1"));
    assert_eq!(menu.items.last().unwrap().as_deref(), Some("Last"));
    let item = menu.items[menu.rows].clone().unwrap();
    nvim.send_mouse("move", "", "", menu.grid, menu.top, 0)
        .unwrap();
    nvim.send_input(&menu.pick_keys(menu.rows)).unwrap();
    pump(&mut ui, &|ui| ui.mouse_menu().is_none());
    assert_eq!(picked().map(|n| format!("Item{n}")), Some(item));

    // The last one on the grid is still a click on its row.
    let menu = open!();
    let row = menu.rows - 1;
    let item = menu.items[row].clone().unwrap();
    nvim.send_mouse("left", "press", "", menu.grid, menu.top + row as u64, 0)
        .unwrap();
    pump(&mut ui, &|ui| ui.mouse_menu().is_none());
    assert_eq!(picked().map(|n| format!("Item{n}")), Some(item));
}

/// Picking past the grid counts only the entries Neovim's menu stops on:
/// separators and disabled entries before and after the target, on the
/// grid and past it, in Normal and in Visual mode (where an entry for
/// Visual mode only shows, and runs on the selection).
#[test]
fn long_mouse_menu_picks_past_separators_and_disabled_entries() {
    let Some((nvim, rx)) = spawn() else { return };
    let info = block_on(nvim.get_api_info()).expect("api info");
    block_on(nvim.install_config_hook(info.channel_id)).expect("hook");
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pending = Vec::new();
    let mut pump = |ui: &mut nvim_ui::ui::UiState, done: &dyn Fn(&nvim_ui::ui::UiState) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            drain(&rx, ui, &mut pending, 20);
            if done(ui) {
                return;
            }
        }
        panic!("timed out; mouse menu: {:?}", ui.mouse_menu());
    };
    pump(&mut ui, &|ui| ui.grids.contains_key(&2));
    // `popup` (not `popup_setpos`) keeps the Visual selection.
    block_on(nvim.command("set mousemodel=popup")).expect("mousemodel");
    block_on(nvim.command("call setline(1, ['one', 'two', 'three'])")).expect("lines");
    // Item1 to Item40, a separator after every fifth, some disabled (Item3
    // on the grid, Item19 to Item21 and Item34 past it), and an entry for
    // each of Normal and Visual mode only.
    block_on(nvim.command(
        "for i in range(1, 40) \
           | exe 'amenu PopUp.Item'.i.' :<C-U>let g:picked = \"Item'.i.'\"<CR>' \
           | if i % 5 == 0 | exe 'amenu PopUp.-s'.i.'- <Nop>' | endif \
         | endfor",
    ))
    .expect("amenu");
    for name in ["Item3", "Item19", "Item20", "Item21", "Item34"] {
        block_on(nvim.command(&format!("amenu disable PopUp.{name}"))).expect("disable");
    }
    block_on(nvim.command("nnoremenu PopUp.NormalOnly :let g:picked = 'NormalOnly'<CR>"))
        .expect("nmenu");
    block_on(nvim.command(
        "vnoremenu PopUp.VisualOnly :<C-U>let g:picked = 'VisualOnly'.line(\"'<\").line(\"'>\")<CR>",
    ))
    .expect("vmenu");
    block_on(nvim.command("amenu PopUp.-end- <Nop>")).expect("separator");
    block_on(nvim.command("amenu PopUp.Last :<C-U>let g:picked = 'Last'<CR>")).expect("last");

    let picked = || {
        let v = block_on(nvim.exec_lua("return vim.g.picked", Vec::new())).expect("picked");
        v.as_str().map(str::to_string)
    };
    macro_rules! open {
        ($visual:expr) => {{
            nvim.send_input(if $visual { "<Esc>ggVj" } else { "<Esc>gg" })
                .unwrap();
            nvim.send_mouse("right", "press", "", 2, 0, 1).unwrap();
            pump(&mut ui, &|ui| {
                ui.mouse_menu().is_some_and(|m| m.items.len() > 3)
            });
            ui.mouse_menu().unwrap()
        }};
    }

    for visual in [false, true] {
        let menu = open!(visual);
        assert!(menu.rows < menu.items.len(), "{:?}", menu.items);
        let names: Vec<_> = menu.items.iter().flatten().map(String::as_str).collect();
        for gone in ["Item3", "Item19", "Item20", "Item21", "Item34"] {
            assert!(!names.contains(&gone), "{gone} is disabled: {names:?}");
        }
        assert_eq!(names.contains(&"NormalOnly"), !visual, "{names:?}");
        assert_eq!(names.contains(&"VisualOnly"), visual, "{names:?}");
        nvim.send_input("<Esc>").unwrap();
        pump(&mut ui, &|ui| ui.mouse_menu().is_none());

        // Right after a separator, right after disabled entries, before a
        // separator, before a disabled entry, the mode's own entry, last.
        let own = if visual { "VisualOnly" } else { "NormalOnly" };
        for target in [
            "Item16", "Item22", "Item25", "Item33", "Item35", own, "Last",
        ] {
            let menu = open!(visual);
            let index = menu
                .items
                .iter()
                .position(|i| i.as_deref() == Some(target))
                .unwrap_or_else(|| panic!("no {target}: {:?}", menu.items));
            assert!(index >= menu.rows, "{target} is on the grid");
            // Separators on the grid and past it, before the target.
            assert!(menu.items[..menu.rows].contains(&None));
            assert!(menu.items[menu.rows..index].contains(&None));
            nvim.send_mouse("move", "", "", menu.grid, 0, 0).unwrap();
            nvim.send_input(&menu.pick_keys(index)).unwrap();
            pump(&mut ui, &|ui| ui.mouse_menu().is_none());
            let want = if target == "VisualOnly" {
                "VisualOnly12"
            } else {
                target
            };
            assert_eq!(picked().as_deref(), Some(want), "visual: {visual}");
        }
    }
}

/// The list of the `PopUp` menu's entries is only sent when it's sure to
/// match Neovim's menu: not while a `MenuPopup` handler added after ours
/// may still change it (ours moves after it, for the next menu), nor for a
/// menu with a submenu. Without it, the menu shows its grid's rows alone.
#[test]
fn long_mouse_menu_list_waits_for_later_menu_popup_handlers() {
    let Some((nvim, rx)) = spawn() else { return };
    let info = block_on(nvim.get_api_info()).expect("api info");
    block_on(nvim.install_config_hook(info.channel_id)).expect("hook");
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pending = Vec::new();
    let mut pump = |ui: &mut nvim_ui::ui::UiState, done: &dyn Fn(&nvim_ui::ui::UiState) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            drain(&rx, ui, &mut pending, 20);
            if done(ui) {
                return;
            }
        }
        panic!("timed out; mouse menu: {:?}", ui.mouse_menu());
    };
    pump(&mut ui, &|ui| ui.grids.contains_key(&2));
    block_on(nvim.command("set mousemodel=popup_setpos")).expect("mousemodel");
    block_on(nvim.command(
        "for i in range(1, 40) | exe 'amenu PopUp.Item'.i.' :let g:picked = \"Item'.i.'\"<CR>' | endfor",
    ))
    .expect("amenu");
    let picked = || {
        let v = block_on(nvim.exec_lua("return vim.g.picked", Vec::new())).expect("picked");
        v.as_str().map(str::to_string)
    };
    macro_rules! open {
        () => {{
            nvim.send_mouse("right", "press", "", 2, 0, 1).unwrap();
            pump(&mut ui, &|ui| {
                ui.mouse_menu().is_some_and(|m| m.items.len() > 3)
            });
            ui.mouse_menu().unwrap()
        }};
    }
    macro_rules! close {
        () => {{
            nvim.send_input("<Esc>").unwrap();
            pump(&mut ui, &|ui| ui.mouse_menu().is_none());
        }};
    }
    macro_rules! pick {
        ($menu:expr, $name:expr) => {{
            let menu = $menu;
            let index = menu
                .items
                .iter()
                .position(|i| i.as_deref() == Some($name))
                .unwrap_or_else(|| panic!("no {}: {:?}", $name, menu.items));
            assert!(index >= menu.rows);
            nvim.send_mouse("move", "", "", menu.grid, 0, 0).unwrap();
            nvim.send_input(&menu.pick_keys(index)).unwrap();
            pump(&mut ui, &|ui| ui.mouse_menu().is_none());
            assert_eq!(picked().as_deref(), Some($name));
        }};
    }

    let menu = open!();
    assert!(menu.rows < menu.items.len());
    close!();

    // A plugin's handler, added after ours, that turns Item30 on and off
    // in turn (on the first time, when it already is).
    block_on(nvim.exec_lua(
        "vim.api.nvim_create_autocmd('MenuPopup', { callback = function()
           vim.g.on = not vim.g.on
           vim.cmd((vim.g.on and 'amenu enable' or 'amenu disable') .. ' PopUp.Item30')
         end })",
        Vec::new(),
    ))
    .expect("handler");
    // Ours ran first this time: no list, not even the last one's.
    let menu = open!();
    assert_eq!(menu.rows, menu.items.len(), "{:?}", menu.items);
    close!();
    // From then on, ours runs last and sees Item30 as the menu does: off,
    // then on.
    let menu = open!();
    assert!(!menu.items.iter().any(|i| i.as_deref() == Some("Item30")));
    pick!(menu, "Item31");
    let menu = open!();
    assert!(menu.items.iter().any(|i| i.as_deref() == Some("Item30")));
    pick!(menu, "Item31");

    // A submenu: whether Neovim shows it can't be told, so no list.
    block_on(nvim.command("amenu PopUp.Sub.A :let g:picked = 'A'<CR>")).expect("submenu");
    let menu = open!();
    assert_eq!(menu.rows, menu.items.len(), "{:?}", menu.items);
    close!();
    block_on(nvim.command("aunmenu PopUp.Sub")).expect("aunmenu");
    let menu = open!();
    pick!(menu, "Item40");
}

/// The mouse's back and forward buttons, as the app sends them (#194),
/// reach `<X1Mouse>` and `<X2Mouse>` mappings, press and release alike.
#[test]
fn side_buttons_reach_x1_and_x2_mappings() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pending = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ui.grids.contains_key(&2) {
        assert!(Instant::now() < deadline, "no window grid");
        drain(&rx, &mut ui, &mut pending, 20);
    }
    block_on(nvim.command(
        "let g:side = [] | \
         nnoremap <X1Mouse> <Cmd>call add(g:side, 'back')<CR> | \
         nnoremap <X2Mouse> <Cmd>call add(g:side, 'forward')<CR>",
    ))
    .expect("mappings");
    let side = || {
        let value = block_on(nvim.exec_lua("return vim.g.side", vec![])).unwrap();
        value
            .as_array()
            .unwrap_or(&Vec::new())
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    };
    let wait_for = |want: &[&str]| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let got = side();
            if got == want {
                return;
            }
            assert!(Instant::now() < deadline, "side buttons: {got:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    for button in ["x1", "x2"] {
        nvim.send_mouse(button, "press", "", 2, 3, 5).unwrap();
        nvim.send_mouse(button, "release", "", 2, 3, 5).unwrap();
    }
    wait_for(&["back", "forward"]);

    // Unmapped, they do nothing: no error, no mode change.
    for lhs in ["<X1Mouse>", "<X2Mouse>"] {
        block_on(nvim.command(&format!("nunmap {lhs}"))).expect("unmap");
    }
    for button in ["x1", "x2"] {
        nvim.send_mouse(button, "press", "", 2, 3, 5).unwrap();
        nvim.send_mouse(button, "release", "", 2, 3, 5).unwrap();
    }
    let mode = block_on(nvim.exec_lua("return vim.api.nvim_get_mode().mode", vec![])).unwrap();
    assert_eq!(mode.as_str(), Some("n"));
    assert_eq!(side(), ["back", "forward"]);
}

/// Started without a terminal (`nohup`, `setsid`, a script), the app fills in
/// what's missing from the login shell, but what it was started with reaches
/// Neovim as it was. The test runs itself again with stdin and stdout off the
/// terminal, and a stand-in login shell.
#[test]
#[cfg(unix)]
fn detached_launch_keeps_the_launch_environment() {
    const CHILD: &str = "NVIM_UI_TEST_DETACHED";
    if let Some(expect) = std::env::var_os(CHILD) {
        detached_child(&expect.to_string_lossy());
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    let dir = std::env::temp_dir().join(format!("nvim-ui-detached-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let shell = dir.join("login-shell");
    std::fs::write(
        &shell,
        "#!/bin/sh\nprintf '%s' __NEOVIM_GPUI_ENV__\n\
         env -i PATH=/login/bin:/usr/bin SHARED=login LOGIN_ONLY=login /usr/bin/env -0\n\
         printf '%s' __NEOVIM_GPUI_ENV_END__\n",
    )
    .unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        dir.join("launch-bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    for (expect, opt_out) in [("merged", None), ("opted_out", Some("1"))] {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "detached_launch_keeps_the_launch_environment",
                "--nocapture",
            ])
            .env(CHILD, expect)
            .env("SHELL", &shell)
            .env("PATH", &path)
            .env("LAUNCH_ONLY", "launch")
            .env("SHARED", "launch")
            .env_remove("LOGIN_ONLY")
            .env_remove("NVIM_GPUI_NO_LOGIN_SHELL")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        if let Some(value) = opt_out {
            command.env("NVIM_GPUI_NO_LOGIN_SHELL", value);
        }
        let status = command.status().unwrap();
        assert!(status.success(), "{expect}: {status}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
fn detached_child(expect: &str) {
    assert!(nvim_ui::env::launched_outside_terminal());
    let config = SpawnConfig {
        args: ["--clean", "-n"].map(Into::into).to_vec(),
        ..Default::default()
    };
    let config = match config.resolve() {
        Ok(config) => config,
        Err(err) => {
            eprintln!("skipping: {err}");
            return;
        }
    };
    let Ok((nvim, _rx)) = Neovim::spawn(&config) else {
        eprintln!("skipping: no nvim");
        return;
    };
    let info = block_on(nvim.get_api_info()).expect("api info");
    block_on(nvim.install_config_hook(info.channel_id)).expect("hook");
    block_on(nvim.ui_attach(40, 10, &UiOptions::default())).expect("ui_attach");
    let got = block_on(nvim.exec_lua(
        "local e = require('neovim_gpui')._environment
         return { vim.env.LAUNCH_ONLY, vim.env.SHARED, vim.env.LOGIN_ONLY or vim.NIL,
                  vim.env.PATH, e.source }",
        vec![],
    ))
    .expect("exec_lua");
    let got: Vec<String> = got
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap_or("nil").to_string())
        .collect();
    let launch_path = std::env::var("PATH").unwrap();
    assert_eq!(got[0], "launch");
    assert_eq!(got[1], "launch");
    assert_eq!(got[4], expect);
    if expect == "merged" {
        assert_eq!(got[2], "login");
        // The login PATH is /login/bin:/usr/bin: its new entry goes just
        // before /usr/bin, or last if the launch PATH lacks /usr/bin.
        let mut want: Vec<&str> = launch_path.split(':').collect();
        let at = want
            .iter()
            .position(|d| *d == "/usr/bin")
            .unwrap_or(want.len());
        want.insert(at, "/login/bin");
        assert_eq!(got[3], want.join(":"));
    } else {
        assert_eq!(got[2], "nil");
        assert_eq!(got[3], launch_path);
    }
}

/// A server started by [`listen`], stopped when the test ends, pass or fail.
#[cfg(unix)]
struct Server(std::process::Child, std::path::PathBuf);

#[cfg(unix)]
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        if let Some(dir) = self.1.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Start `nvim --headless --listen` in a fresh folder, as `:connect` finds a
/// server, and wait until it takes connections.
///
/// The socket file appears when Neovim binds it, a moment before it listens,
/// and a connect in between is refused (#151): so wait for a connect to work,
/// not for the file.
#[cfg(unix)]
fn listen(name: &str, args: &[&str]) -> Option<Server> {
    let dir = temp_dir().join(format!("nvim-gpui-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let addr = dir.join("nvim.sock");
    let _ = std::fs::remove_file(&addr);
    let Ok(child) = std::process::Command::new("nvim")
        .args(["--headless", "--clean", "-n", "--listen"])
        .arg(&addr)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .spawn()
    else {
        eprintln!("skipping: no nvim");
        return None;
    };
    let mut server = Server(child, addr);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match std::os::unix::net::UnixStream::connect(&server.1) {
            Ok(_) => return Some(server),
            Err(err) => {
                if let Ok(Some(status)) = server.0.try_wait() {
                    panic!("the {name} server quit before listening: {status}");
                }
                assert!(
                    Instant::now() < deadline,
                    "the {name} server isn't listening at {}: {err}",
                    server.1.display()
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// #98: a UI that attaches to a server an earlier UI drew (and detached
/// from) gets every window's text and position, not a blank screen.
#[cfg(unix)]
#[test]
fn reattaching_to_a_server_draws_its_windows() {
    let Some(server) = listen("reattach", &[]) else {
        return;
    };
    let addr = server.1.to_str().unwrap();
    let size = (60, 16);

    // The first UI: set up a split and a float, and see them drawn.
    let (first, rx) = Neovim::connect(addr).expect("connect");
    block_on(first.ui_attach(size.0, size.1, &UiOptions::default())).unwrap();
    block_on(first.exec_lua(
        r#"
        vim.api.nvim_buf_set_lines(0, 0, -1, false, { "top line", "second" })
        vim.cmd("split")
        local buf = vim.api.nvim_create_buf(false, true)
        vim.api.nvim_buf_set_lines(buf, 0, -1, false, { "floating" })
        vim.api.nvim_open_win(buf, false,
          { relative = "editor", row = 3, col = 10, width = 12, height = 1 })
        "#,
        vec![],
    ))
    .unwrap();
    let (mut ui, mut pending) = (nvim_ui::ui::UiState::new(), Vec::new());
    drain(&rx, &mut ui, &mut pending, 500);
    assert_eq!(
        ui.placements.len(),
        3,
        "two windows and a float: {:?}",
        ui.placements
    );
    first.ui_detach().unwrap();
    drop((first, rx));

    // The next UI, as the app attaches to a shared server.
    let (next, rx) = Neovim::connect(addr).expect("reconnect");
    let version = block_on(next.get_api_info()).unwrap().version;
    let layout =
        block_on(next.ui_attach_shared(size.0, size.1, &UiOptions::default(), version)).unwrap();
    assert_eq!(layout.len(), 2, "the split's windows: {layout:?}");
    let mut ui = nvim_ui::ui::UiState::new();
    ui.pending_layout = Some(layout);
    let mut pending = Vec::new();
    drain(&rx, &mut ui, &mut pending, 500);
    assert!(ui.pending_layout.is_none(), "the first flush placed them");

    let text = |win: &nvim_ui::ui::Placement| {
        let (grid, _) = ui.placements.iter().find(|(_, p)| *p == win).unwrap();
        ui.grids[grid].row_text(0).trim_end().to_string()
    };
    let windows: Vec<_> = ui
        .placements
        .values()
        .filter(|p| matches!(p, nvim_ui::ui::Placement::Window { .. }))
        .collect();
    assert_eq!(windows.len(), 2, "{:?}", ui.placements);
    for win in windows {
        assert_eq!(text(win), "top line", "{win:?}");
    }
    let float = ui
        .placements
        .values()
        .find(|p| matches!(p, nvim_ui::ui::Placement::Float { .. }))
        .expect("the float is placed");
    assert_eq!(text(float), "floating");
    assert_eq!(float.origin(), (3.0, 10.0));
    assert!(
        !messages(&next).contains(nvim_ui::STALE_GRIDS_WARNING),
        "no other UI, nothing to warn of"
    );
}

/// What `:messages` shows.
#[cfg(unix)]
fn messages(nvim: &Neovim) -> String {
    let out = block_on(nvim.exec_lua("return vim.fn.execute('messages')", vec![])).unwrap();
    out.as_str().unwrap_or_default().to_string()
}

/// #109: attaching to a Neovim older than 0.13 that another UI is still
/// attached to can't have it redraw its windows, so say text may be missing.
#[cfg(unix)]
#[test]
fn reattaching_beside_another_ui_warns_on_old_neovim() {
    let Some(server) = listen("beside", &[]) else {
        return;
    };
    let addr = server.1.to_str().unwrap();
    let (other, _orx) = Neovim::connect(addr).expect("connect");
    block_on(other.ui_attach(60, 16, &UiOptions::default())).unwrap();

    let (next, _rx) = Neovim::connect(addr).expect("connect again");
    let version = block_on(next.get_api_info()).unwrap().version;
    block_on(next.ui_attach_shared(60, 16, &UiOptions::default(), version)).unwrap();
    let old = version
        < nvim_ui::Version {
            major: 0,
            minor: 13,
            patch: 0,
        };
    // The other UI gets it too: say whose it is.
    assert!(nvim_ui::STALE_GRIDS_WARNING.starts_with("neovim-gpui: "));
    assert_eq!(
        messages(&next).contains(nvim_ui::STALE_GRIDS_WARNING),
        old,
        "Neovim {version}"
    );
}

/// `:connect` to an address nothing listens at (#99): Neovim has already
/// closed our channel, but it keeps running, so the app can go back to it
/// through its own server, unsaved edit and all, and say why there.
// `pid_of` and `process_alive` read /proc.
#[cfg(target_os = "linux")]
#[test]
fn a_failed_connect_can_go_back_to_the_neovim_it_left() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    nvim.send_input("iunsaved<Esc>").unwrap();
    drain(&rx, &mut nvim_ui::ui::UiState::new(), &mut Vec::new(), 200);
    let home = block_on(nvim.server_address()).expect("its server");
    let pid = pid_of(&nvim);
    let dir = temp_dir().join(format!("nvim-gpui-bad-connect-{}", std::process::id()));
    let addr = dir.join("typo.sock");
    let addr = addr.to_str().unwrap();
    nvim.send_input(&format!(":connect {addr}<CR>")).unwrap();
    let events = redraw_until(&rx, |e| {
        e.iter().any(|e| matches!(e, RedrawEvent::Connect { .. }))
    });
    assert!(events.contains(&RedrawEvent::Connect {
        server_addr: addr.into()
    }));
    let err = Neovim::connect(addr).err().expect("nothing listens there");
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    assert!(process_alive(pid), "the Neovim we left keeps running");

    // Back to the Neovim we had, as the app goes back: our earlier UI drew
    // it, so attach as to a shared server (#98), and it draws again.
    let (back, rx2) = Neovim::connect(&home).expect("connect to the one we left");
    back.take_over(&nvim);
    drop(nvim);
    assert!(back.drawn_before());
    let version = block_on(back.get_api_info()).unwrap().version;
    let layout =
        block_on(back.ui_attach_shared(60, 15, &UiOptions::default(), version)).expect("attach");
    let mut ui = nvim_ui::ui::UiState::new();
    ui.pending_layout = Some(layout);
    drain(&rx2, &mut ui, &mut Vec::new(), 500);
    let (grid, _) = ui
        .placements
        .iter()
        .find(|(_, p)| matches!(p, nvim_ui::ui::Placement::Window { .. }))
        .expect("its window is placed");
    assert_eq!(
        ui.grids[grid].row_text(0).trim_end(),
        "unsaved",
        "its text draws"
    );
    let line = block_on(back.exec_lua("return vim.api.nvim_get_current_line()", vec![])).unwrap();
    assert_eq!(line.as_str(), Some("unsaved"));
    assert_eq!(pid_of(&back), pid, "the same Neovim, not a new one");
    let modified = block_on(back.exec_lua("return vim.bo.modified", vec![])).unwrap();
    assert_eq!(modified, rmpv::Value::from(true));
    back.echo_error(&format!("Couldn't connect to {addr}: {err}"))
        .unwrap();
    let messages = block_on(back.exec_lua("return vim.fn.execute('messages')", vec![])).unwrap();
    assert!(
        messages
            .as_str()
            .unwrap_or("")
            .contains("Couldn't connect to"),
        "{messages}"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(process_alive(pid), "letting go of the old channel keeps it");
    // It's still ours: closing the window stops it, as before `:connect`.
    assert!(!back.is_shared());
    drop(back);
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!process_alive(pid), "left running");
}

/// #333: the same from a Neovim we own (the one `:restart` starts), which
/// quits once no UI is attached: `:connect` detaches us, but it waits for us
/// to come back, unsaved changes and all.
#[cfg(target_os = "linux")]
#[test]
fn a_failed_connect_can_go_back_to_a_restarted_neovim() {
    let Some(server) = listen("own-connect", &[]) else {
        return;
    };
    let home = server.1.to_str().unwrap().to_owned();
    let (nvim, rx) = Neovim::connect(&home).expect("connect");
    nvim.own_server().unwrap();
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    nvim.send_input("iunsaved<Esc>").unwrap();
    drain(&rx, &mut nvim_ui::ui::UiState::new(), &mut Vec::new(), 200);
    let pid = pid_of(&nvim);
    let dir = temp_dir().join(format!("nvim-gpui-own-connect-{}", std::process::id()));
    let addr = dir.join("typo.sock");
    let addr = addr.to_str().unwrap();
    nvim.send_input(&format!(":connect {addr}<CR>")).unwrap();
    redraw_until(&rx, |e| {
        e.iter().any(|e| matches!(e, RedrawEvent::Connect { .. }))
    });
    assert!(Neovim::connect(addr).is_err(), "nothing listens there");
    // Time for a quit scheduled on UILeave to have run.
    std::thread::sleep(Duration::from_millis(500));
    assert!(process_alive(pid), "the Neovim we left quit");

    let (back, rx2) = Neovim::connect(&home).expect("connect to the one we left");
    back.take_over(&nvim);
    drop(nvim);
    let version = block_on(back.get_api_info()).unwrap().version;
    block_on(back.ui_attach_shared(60, 15, &UiOptions::default(), version)).expect("attach");
    drain(&rx2, &mut nvim_ui::ui::UiState::new(), &mut Vec::new(), 200);
    let line = block_on(back.exec_lua("return vim.api.nvim_get_current_line()", vec![])).unwrap();
    assert_eq!(line.as_str(), Some("unsaved"));
    let modified = block_on(back.exec_lua("return vim.bo.modified", vec![])).unwrap();
    assert_eq!(modified, rmpv::Value::from(true));
    // Still ours: letting go of it stops it.
    drop(back);
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!process_alive(pid), "left running");
}

/// Type `command` (`:connect` or `:connect!` to an address) in `nvim`, our
/// UI, and once Neovim has detached us, ask the Neovim we left at `home`, as
/// the app does before it lets go of one of its own (#350): the connection
/// back to it and why the window stays, or `None` to go ahead.
#[cfg(target_os = "linux")]
fn connect_from_ours(
    nvim: &Neovim,
    rx: &async_channel::Receiver<Notification>,
    home: &str,
    command: &str,
) -> Option<(Neovim, async_channel::Receiver<Notification>, String)> {
    let dir = temp_dir().join(format!("nvim-gpui-unsaved-{}", std::process::id()));
    let addr = dir.join("other.sock");
    let addr = addr.to_str().unwrap();
    nvim.send_input(&format!(":{command} {addr}<CR>")).unwrap();
    redraw_until(rx, |e| {
        e.iter().any(|e| matches!(e, RedrawEvent::Connect { .. }))
    });
    assert!(
        !nvim.is_shared(),
        "the app stops this Neovim when it leaves"
    );
    block_on(Neovim::refuse_connect(home, addr))
}

/// Wait up to 5 s for the process `pid` to end; whether it did.
#[cfg(target_os = "linux")]
fn ends(pid: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    !process_alive(pid)
}

/// #350: a plain `:connect` from the window's embedded Neovim, which the app
/// stops when it leaves, stays there while it has unsaved changes, and
/// says why and how to go on: its buffer and window are still there.
#[cfg(target_os = "linux")]
#[test]
fn plain_connect_keeps_an_embedded_neovim_with_unsaved_changes() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    nvim.send_input("iunsaved<Esc>").unwrap();
    drain(&rx, &mut nvim_ui::ui::UiState::new(), &mut Vec::new(), 200);
    let home = block_on(nvim.server_address()).expect("its server");
    let pid = pid_of(&nvim);
    let (back, rx2, message) = connect_from_ours(&nvim, &rx, &home, "connect").expect("it stays");
    assert!(
        message.contains("unsaved changes or running programs ([No Name])"),
        "{message}"
    );
    assert!(message.contains(":connect!"), "{message}");

    // Back to it, as the app goes back after a failed `:connect`.
    back.take_over(&nvim);
    drop(nvim);
    let version = block_on(back.get_api_info()).unwrap().version;
    block_on(back.ui_attach_shared(60, 15, &UiOptions::default(), version)).expect("attach");
    drain(&rx2, &mut nvim_ui::ui::UiState::new(), &mut Vec::new(), 200);
    assert_eq!(pid_of(&back), pid, "the same Neovim");
    let line = block_on(back.exec_lua("return vim.api.nvim_get_current_line()", vec![])).unwrap();
    assert_eq!(line.as_str(), Some("unsaved"));
    let modified = block_on(back.exec_lua("return vim.bo.modified", vec![])).unwrap();
    assert_eq!(modified, rmpv::Value::from(true));
    let windows = block_on(back.exec_lua("return #vim.api.nvim_list_wins()", vec![])).unwrap();
    assert_eq!(windows.as_u64(), Some(1));
    // Still ours.
    assert!(!back.is_shared());
    drop(back);
    assert!(ends(pid), "left running");
}

/// #350: the same from the Neovim `:restart` started, which the app also
/// stops when it leaves.
#[cfg(target_os = "linux")]
#[test]
fn plain_connect_keeps_a_restarted_neovim_with_unsaved_changes() {
    let Some(server) = listen("own-unsaved", &[]) else {
        return;
    };
    let home = server.1.to_str().unwrap().to_owned();
    let (nvim, rx) = Neovim::connect(&home).expect("connect");
    nvim.own_server().unwrap();
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    nvim.send_input("iunsaved<Esc>").unwrap();
    drain(&rx, &mut nvim_ui::ui::UiState::new(), &mut Vec::new(), 200);
    let pid = pid_of(&nvim);
    let (back, rx2, message) = connect_from_ours(&nvim, &rx, &home, "connect").expect("it stays");
    assert!(message.contains("[No Name]"), "{message}");
    back.take_over(&nvim);
    drop(nvim);
    let version = block_on(back.get_api_info()).unwrap().version;
    block_on(back.ui_attach_shared(60, 15, &UiOptions::default(), version)).expect("attach");
    drain(&rx2, &mut nvim_ui::ui::UiState::new(), &mut Vec::new(), 200);
    assert_eq!(pid_of(&back), pid, "the same Neovim");
    let line = block_on(back.exec_lua("return vim.api.nvim_get_current_line()", vec![])).unwrap();
    assert_eq!(line.as_str(), Some("unsaved"));
    drop(back);
    assert!(ends(pid), "left running");
}

/// #350: `:connect!` stops the Neovim it leaves, unsaved changes or not, as
/// Neovim's own `:connect!` does: the window doesn't stay.
#[cfg(target_os = "linux")]
#[test]
fn connect_bang_leaves_a_neovim_with_unsaved_changes() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    nvim.send_input("iunsaved<Esc>").unwrap();
    drain(&rx, &mut nvim_ui::ui::UiState::new(), &mut Vec::new(), 200);
    let home = block_on(nvim.server_address()).expect("its server");
    let pid = pid_of(&nvim);
    assert!(connect_from_ours(&nvim, &rx, &home, "connect!").is_none());
    assert!(ends(pid), "`:connect!` stops it");
}

/// #350: with nothing unsaved (edits written), a plain `:connect` goes
/// ahead as before, and the Neovim it leaves stops.
#[cfg(target_os = "linux")]
#[test]
fn plain_connect_leaves_a_neovim_with_nothing_unsaved() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    let dir = temp_dir().join(format!("nvim-gpui-saved-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("saved.txt");
    nvim.send_input(&format!(
        ":edit {}<CR>isaved<Esc>:write<CR>",
        file.display()
    ))
    .unwrap();
    drain(&rx, &mut nvim_ui::ui::UiState::new(), &mut Vec::new(), 300);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "saved\n");
    let home = block_on(nvim.server_address()).expect("its server");
    let pid = pid_of(&nvim);
    assert!(connect_from_ours(&nvim, &rx, &home, "connect").is_none());
    assert!(process_alive(pid), "plain `:connect` leaves it running");
    // The app lets go of it, which stops it.
    drop(nvim);
    assert!(ends(pid), "left running");
}

/// #356: a terminal running a program counts as unsaved, by the rule
/// closing a terminal's tab asks by: a plain `:connect` from the window's
/// own Neovim stays there, with no modified file, naming the program, and
/// the program keeps running. An idle shell doesn't count, and once the
/// program has finished nothing holds `:connect` back.
#[cfg(target_os = "linux")]
#[test]
fn plain_connect_keeps_a_neovim_running_a_program_in_a_terminal() {
    let Some((nvim, rx)) = spawn() else { return };
    // As the app does: the rule comes with the config hook's modules.
    let info = block_on(nvim.get_api_info()).unwrap();
    block_on(nvim.install_config_hook(info.channel_id)).expect("config hook");
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    // An idle shell, and a program running in another terminal.
    nvim.send_input(":set shell=sh<CR>:terminal<CR>:terminal sleep 600<CR>")
        .unwrap();
    drain(&rx, &mut nvim_ui::ui::UiState::new(), &mut Vec::new(), 500);
    let job = block_on(nvim.exec_lua("return vim.b.terminal_job_pid", vec![]))
        .unwrap()
        .as_u64()
        .expect("the terminal's job");
    let term = block_on(nvim.exec_lua("return vim.api.nvim_get_current_buf()", vec![])).unwrap();
    let terminals = "return #vim.tbl_filter(function(b) return vim.bo[b].buftype == 'terminal' \
                     end, vim.api.nvim_list_bufs())";
    let count = block_on(nvim.exec_lua(terminals, vec![])).unwrap();
    assert_eq!(count.as_u64(), Some(2), "both terminals are open");
    assert!(process_alive(job));
    let home = block_on(nvim.server_address()).expect("its server");
    let pid = pid_of(&nvim);
    let (back, rx2, message) = connect_from_ours(&nvim, &rx, &home, "connect").expect("it stays");
    assert!(
        message.contains("running programs (sleep in a terminal)"),
        "the idle shell isn't listed: {message}"
    );
    back.take_over(&nvim);
    drop(nvim);
    let version = block_on(back.get_api_info()).unwrap().version;
    block_on(back.ui_attach_shared(60, 15, &UiOptions::default(), version)).expect("attach");
    drain(&rx2, &mut nvim_ui::ui::UiState::new(), &mut Vec::new(), 200);
    assert_eq!(pid_of(&back), pid, "the same Neovim");
    assert!(process_alive(job), "the program keeps running");

    // Once it has finished, the idle shell left doesn't hold `:connect` back.
    let stop =
        "local chan = vim.bo[...].channel vim.fn.jobstop(chan) vim.fn.jobwait({ chan }, 2000)";
    block_on(back.exec_lua(stop, vec![term])).unwrap();
    assert!(ends(job), "the program stops");
    let count = block_on(back.exec_lua(terminals, vec![])).unwrap();
    assert_eq!(count.as_u64(), Some(2), "the shell is still open");
    assert!(connect_from_ours(&back, &rx2, &home, "connect").is_none());
    assert!(process_alive(pid), "plain `:connect` leaves it running");
    drop(back);
    assert!(ends(pid), "left running");
}

/// #332: once the window detaches from a server, the config hook leaves it
/// as it was: nothing more is sent to the closed channel (no "Invalid
/// channel" errors in the UI still attached), vim.ui.select and
/// vim.ui.input are Neovim's own again, and g:neovim_gpui_running is unset.
/// A window that attaches later sets it all up again.
#[cfg(unix)]
#[test]
fn detaching_leaves_the_server_as_it_was() {
    let Some(server) = listen("detach", &[]) else {
        return;
    };
    let addr = server.1.to_str().unwrap();
    // Standing in for the terminal UI that stays.
    let (other, _other_rx) = Neovim::connect(addr).expect("connect");
    let ui_fns = "return tostring(vim.ui.select) .. ' ' .. tostring(vim.ui.input)";
    let builtin = lua(&other, ui_fns);
    let attach = || {
        let (nvim, rx) = Neovim::connect(addr).expect("connect");
        let info = block_on(nvim.get_api_info()).unwrap();
        block_on(nvim.install_config_hook(info.channel_id)).unwrap();
        block_on(nvim.ui_attach_shared(60, 16, &UiOptions::default(), info.version)).unwrap();
        assert_eq!(count_notes(&rx, &[nvim_ui::CONFIG_NOTIFICATION], 300), [1]);
        (nvim, rx)
    };
    let running = || lua(&other, "return vim.g.neovim_gpui_running");

    let (first, rx) = attach();
    let first_chan = block_on(first.get_api_info()).unwrap().channel_id;
    assert_eq!(running(), rmpv::Value::from(1));
    assert_ne!(lua(&other, ui_fns), builtin, "the GUI's quick pick");
    first.ui_detach().unwrap();
    drop((first, rx));
    let deadline = Instant::now() + Duration::from_secs(5);
    while lua(&other, "return #vim.api.nvim_list_uis()") != rmpv::Value::from(0) {
        assert!(Instant::now() < deadline, "the window never detached");
        std::thread::sleep(Duration::from_millis(20));
    }

    // What sent to the window: a cursor move, a buffer switch, a panel. Its
    // channel may still be open here (our client holds the socket), so
    // count what is sent to it rather than wait for "Invalid channel".
    lua(
        &other,
        &format!(
            r#"_G.sent = {{}}
            local rpcnotify = vim.rpcnotify
            vim.rpcnotify = function(chan, method, ...)
              if chan == {first_chan} then table.insert(_G.sent, method) end
              return rpcnotify(chan, method, ...)
            end
            vim.cmd('enew')
            vim.api.nvim_exec_autocmds('CursorMoved', {{}})
            require('neovim_gpui').widget({{ id = 'panel', title = 'Panel' }}):set({{ t = 'text', text = 'hi' }})"#
        ),
    );
    std::thread::sleep(Duration::from_millis(200));
    let sent = lua(&other, "return vim.inspect(_G.sent)");
    assert_eq!(sent.as_str(), Some("{}"), "sent to the window that left");
    assert_eq!(lua(&other, ui_fns), builtin, "Neovim's own vim.ui.select");
    assert_eq!(running(), rmpv::Value::Nil);

    // The next window sets it all up again, and hears of a new buffer.
    let (next, rx) = attach();
    assert_eq!(running(), rmpv::Value::from(1));
    assert_ne!(lua(&other, ui_fns), builtin, "the GUI's quick pick again");
    lua(&next, "vim.cmd('enew')");
    assert_eq!(count_notes(&rx, &[nvim_ui::STATE_NOTIFICATION], 300), [1]);
}

/// Wait up to `ms` for notifications, returning how many of each `methods`
/// arrived (in that order).
fn count_notes(
    rx: &async_channel::Receiver<Notification>,
    methods: &[&str],
    ms: u64,
) -> Vec<usize> {
    let deadline = Instant::now() + Duration::from_millis(ms);
    let mut counts = vec![0; methods.len()];
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(n) => {
                if let Some(i) = methods.iter().position(|m| *m == n.method) {
                    counts[i] += 1;
                }
            }
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    counts
}

/// #118: the config hook runs again each time the app attaches to a Neovim
/// it drew before (`:connect` back to a server, or back after a failed
/// `:connect`). It must leave one copy of each handler, all talking to the
/// newest channel, not one more per attach.
#[cfg(unix)]
#[test]
fn the_config_hook_runs_again_without_doubling_up() {
    let Some(server) = listen("rehook", &[]) else {
        return;
    };
    let addr = server.1.to_str().unwrap();
    // The hook's autocmds by event, and how often its loader is installed.
    let hooked = |nvim: &Neovim| {
        let code = r#"
            local per_event = {}
            for _, au in ipairs(vim.api.nvim_get_autocmds({ group = "neovim_gpui_hook" })) do
              per_event[au.event] = (per_event[au.event] or 0) + 1
            end
            -- neovim_gpui.win's WinLeave and TabClosed, for the title's window.
            per_event.normal_win = #vim.api.nvim_get_autocmds({ group = "neovim_gpui.win" })
            local hook = package.loaded["neovim_gpui._hook"]
            per_event.loaders = #vim.tbl_filter(function(l)
              return l == hook.loader
            end, package.loaders)
            return vim.inspect(per_event)
        "#;
        lua(nvim, code).as_str().unwrap().to_string()
    };
    let (mut first, mut last) = (None, None);
    for round in 0..3 {
        let (nvim, rx) = Neovim::connect(addr).expect("connect");
        let info = block_on(nvim.get_api_info()).unwrap();
        block_on(nvim.install_config_hook(info.channel_id)).expect("hook");
        if round == 0 {
            block_on(nvim.ui_attach(60, 16, &UiOptions::default())).unwrap();
            // Loaded now, so later runs find it wrapped already.
            lua(&nvim, "require('vim.lsp.util')");
        } else {
            block_on(nvim.ui_attach_shared(60, 16, &UiOptions::default(), info.version)).unwrap();
        }
        let config = count_notes(&rx, &[nvim_ui::CONFIG_NOTIFICATION], 300);
        assert_eq!(config, [1], "round {round}: one config notification");
        if round == 0 {
            first = Some(hooked(&nvim));
        }
        if round < 2 {
            nvim.ui_detach().unwrap();
            drop((nvim, rx));
        } else {
            last = Some((nvim, rx));
        }
    }
    let (nvim, rx) = last.unwrap();

    // As many handlers per hooked event as after the first run, all in the
    // hook's group, and its package loader once.
    let (first, now) = (first.unwrap(), hooked(&nvim));
    assert!(first.contains("CursorMoved = 1"), "{first}");
    assert!(first.contains("normal_win = 2"), "{first}");
    assert_eq!(now, first);

    // A new buffer: one state notification, not one per run of the hook,
    // and no handler left talking to a closed channel.
    lua(&nvim, "vim.v.errmsg = '' vim.cmd('enew')");
    let state = count_notes(&rx, &[nvim_ui::STATE_NOTIFICATION], 300);
    assert_eq!(state, [1], "one state notification for one :enew");

    // A hover float: reported once, to us.
    lua(
        &nvim,
        "vim.lsp.util.open_floating_preview({ 'docs' }, 'markdown', {})",
    );
    let hover = count_notes(&rx, &[nvim_ui::HOVER_NOTIFICATION], 300);
    assert_eq!(hover, [1], "one hover notification");

    // The default mappings talk to this channel, not the first one's.
    let zoom = if cfg!(target_os = "macos") {
        "<D-0>"
    } else {
        "<C-0>"
    };
    nvim.send_input(zoom).unwrap();
    let zooms = count_notes(&rx, &[nvim_ui::ZOOM_NOTIFICATION], 300);
    assert_eq!(zooms, [1], "{zoom} zooms this window");
    let err = lua(&nvim, "return vim.v.errmsg");
    assert_eq!(err.as_str(), Some(""), "no errors from stale handlers");
}

/// The latest [`nvim_ui::BufferState`] once `ms` pass with no new one.
fn settled_state(rx: &async_channel::Receiver<Notification>, ms: u64) -> nvim_ui::BufferState {
    let mut state = None;
    let mut quiet = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && (state.is_none() || quiet.elapsed().as_millis() < ms as u128)
    {
        match rx.try_recv() {
            Ok(n) if n.method == nvim_ui::STATE_NOTIFICATION => {
                state = n.params.first().and_then(nvim_ui::BufferState::from_value);
                quiet = Instant::now();
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    state.expect("buffer state")
}

#[test]
fn a_focused_float_keeps_the_title_of_the_window_behind_it() {
    let Some((nvim, rx)) = spawn_hooked("") else {
        eprintln!("skipping: no nvim");
        return;
    };
    let dir = temp_dir();
    let file = dir
        .join("nvim-gpui-title.txt")
        .to_string_lossy()
        .into_owned();
    // Opening the file and entering a float in one go: the float is entered
    // before the state for the file is ever sent.
    let open_float = r#"
        local buf = vim.api.nvim_create_buf(false, true)
        vim.bo[buf].filetype = "TelescopePrompt"
        vim.bo[buf].buftype = "prompt"
        return vim.api.nvim_open_win(buf, true,
          { relative = "editor", row = 2, col = 2, width = 20, height = 1 })
    "#;
    block_on(nvim.exec_lua(
        &format!("vim.cmd.edit(...) {open_float}"),
        vec![file.clone().into()],
    ))
    .expect("open");
    let state = settled_state(&rx, 200);
    assert_eq!(state.name, file, "the file, not the prompt");
    assert_eq!(state.buftype, "");

    // A float closing straight onto another window: that one, even in the
    // same turn.
    let other = dir
        .join("nvim-gpui-other.txt")
        .to_string_lossy()
        .into_owned();
    block_on(nvim.exec_lua(
        "local float = vim.api.nvim_get_current_win()
         vim.cmd('wincmd p')
         vim.cmd.split(...)
         vim.api.nvim_set_current_win(float)
         vim.cmd('wincmd p')
         vim.api.nvim_win_close(float, true)",
        vec![other.clone().into()],
    ))
    .expect("close");
    let state = settled_state(&rx, 200);
    assert_eq!(state.name, other, "the window it closed onto");

    // A float in a tab whose normal window was never left: that window.
    lua(&nvim, &format!("vim.cmd('tabnew') {open_float}"));
    let state = settled_state(&rx, 200);
    assert_eq!(state.name, "", "the new tab's empty window");
    assert_eq!(state.buftype, "");

    // Special buffers in normal windows keep their naming.
    lua(&nvim, "vim.cmd('wincmd p | terminal')");
    let state = settled_state(&rx, 200);
    assert_eq!(state.buftype, "terminal");
}

/// #125: mistakes in `g:neovim_gpui` show one warning at startup, listing
/// them all, and startup carries on. The hook running again (`:connect`)
/// doesn't say it twice.
#[test]
fn a_mistaken_config_warns_once_and_still_starts() {
    let Some((nvim, rx)) =
        spawn_hooked("lua vim.g.neovim_gpui = { densty = 'compact', hover = 0.8, tabs = false }")
    else {
        eprintln!("skipping: no nvim");
        return;
    };
    // The config still reaches the app.
    let config = count_notes(&rx, &[nvim_ui::CONFIG_NOTIFICATION], 1000);
    assert_eq!(config, [1]);
    let messages = || {
        lua(&nvim, "return vim.fn.execute('messages')")
            .as_str()
            .unwrap()
            .to_string()
    };
    let text = messages();
    assert_eq!(
        text.matches("g:neovim_gpui has mistakes").count(),
        1,
        "{text}"
    );
    assert!(
        text.contains("g:neovim_gpui.densty: unknown option (did you mean density?)"),
        "{text}"
    );
    assert!(
        text.contains("g:neovim_gpui.hover: expected boolean|table, got number"),
        "{text}"
    );
    assert!(text.contains(":checkhealth neovim_gpui"), "{text}");
    assert!(!text.contains("tabs"), "{text}");

    let info = block_on(nvim.get_api_info()).expect("api info");
    block_on(nvim.install_config_hook(info.channel_id)).expect("hook again");
    let config = count_notes(&rx, &[nvim_ui::CONFIG_NOTIFICATION], 500);
    assert_eq!(config, [1]);
    let text = messages();
    assert_eq!(
        text.matches("g:neovim_gpui has mistakes").count(),
        1,
        "{text}"
    );
}

/// Apply redraws to `ui` and the wheel keys Neovim reports to its
/// `wheel_maps` until `done` is true of them, or panic after a timeout.
fn wait_wheel_maps(
    rx: &async_channel::Receiver<Notification>,
    ui: &mut nvim_ui::ui::UiState,
    what: &str,
    done: impl Fn(nvim_ui::wheel::WheelMaps) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut pending = Vec::new();
    let mut told = false;
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(n) if n.method == "redraw" => {
                pending.extend(n.redraw);
                if let Some(end) = pending.iter().rposition(|e| *e == RedrawEvent::Flush) {
                    let rest = pending.split_off(end + 1);
                    for e in std::mem::replace(&mut pending, rest) {
                        ui.apply(e);
                    }
                }
            }
            Ok(n) if n.method == nvim_ui::WHEEL_NOTIFICATION => {
                ui.wheel_maps = nvim_ui::wheel::WheelMaps::decode(&n.params).expect("wheel params");
                told = true;
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
        if told && pending.is_empty() && done(ui.wheel_maps) {
            return;
        }
    }
    panic!("timed out waiting for {what}; have {:?}", ui.wheel_maps);
}

#[test]
fn wheel_mappings_are_reported_and_run() {
    let Some((nvim, rx)) = spawn_hooked("set nomore") else {
        eprintln!("skipping: no nvim");
        return;
    };
    let mut ui = nvim_ui::ui::UiState::new();
    // With nothing mapped the GUI is told so, and scrolls smoothly.
    wait_wheel_maps(&rx, &mut ui, "the first report", |m| m.is_empty());
    block_on(nvim.command("call setline(1, map(range(1, 100), 'v:val'))")).unwrap();
    let grid = |ui: &nvim_ui::ui::UiState| {
        *ui.scroll
            .iter()
            .find(|(_, s)| s.win.is_some())
            .expect("window")
            .0
    };
    let top = || lua(&nvim, "return vim.fn.line('w0')").as_i64().unwrap();

    // The usual remap. Leaving the command line tells the GUI at once.
    nvim.send_input(":nnoremap <lt>ScrollWheelDown> <lt>C-E><CR>")
        .unwrap();
    wait_wheel_maps(&rx, &mut ui, "<ScrollWheelDown>", |m| {
        m.contains("down", "")
    });
    assert!(!ui.wheel_maps.contains("up", ""));
    assert!(!ui.wheel_maps.contains("down", "C"));
    // Sent to Neovim, the wheel runs it: one line, not the usual three.
    let g = grid(&ui);
    nvim.send_mouse("wheel", "down", "", g, 2, 2).unwrap();
    nvim.send_mouse("wheel", "down", "", g, 2, 2).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while top() != 3 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(top(), 3, "two <C-E>s");

    // Ctrl and the wheel; the plain wheel up still isn't mapped.
    nvim.send_input(":nnoremap <lt>C-ScrollWheelUp> <lt>Cmd>let g:zoomed = 1<lt>CR><CR>")
        .unwrap();
    wait_wheel_maps(&rx, &mut ui, "<C-ScrollWheelUp>", |m| m.contains("up", "C"));
    assert!(!ui.wheel_maps.contains("up", ""));
    nvim.send_mouse("wheel", "up", "C", grid(&ui), 2, 2)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while lua(&nvim, "return vim.g.zoomed").as_i64() != Some(1) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(lua(&nvim, "return vim.g.zoomed").as_i64(), Some(1));
    assert_eq!(top(), 3, "Ctrl and the wheel ran the mapping, not a scroll");

    // A buffer's own mapping counts only in that buffer.
    nvim.send_input(":nnoremap <lt>buffer> <lt>S-ScrollWheelDown> <lt>Nop><CR>")
        .unwrap();
    wait_wheel_maps(&rx, &mut ui, "the buffer's mapping", |m| {
        m.contains("down", "S")
    });
    nvim.send_input(":enew<CR>").unwrap();
    wait_wheel_maps(&rx, &mut ui, "another buffer", |m| {
        !m.contains("down", "S") && m.contains("down", "")
    });
    nvim.send_input(":buffer 1<CR>").unwrap();
    wait_wheel_maps(&rx, &mut ui, "back in the buffer", |m| {
        m.contains("down", "S")
    });

    // Insert mode has none of them.
    nvim.send_input("i").unwrap();
    wait_wheel_maps(&rx, &mut ui, "Insert mode", |m| m.is_empty());
    nvim.send_input("<Esc>").unwrap();
    wait_wheel_maps(&rx, &mut ui, "Normal mode", |m| m.contains("up", "C"));
}

/// What the editor's message line shows when the layout has no item for
/// it (#222) is what Neovim sends: it leaves out the mode under
/// 'noshowmode' (but still says "recording", as on its own message line),
/// pending keys under 'noshowcmd' and the search count with 'shortmess' S.
#[test]
fn the_message_line_follows_showmode_showcmd_and_shortmess() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(60, 15, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pending = Vec::new();
    drain(&rx, &mut ui, &mut pending, 300);
    lua(
        &nvim,
        "vim.api.nvim_buf_set_lines(0, 0, -1, false, {'ab', 'ab', 'ab'})",
    );
    let text = |t: &nvim_ui::redraw::StyledText| nvim_ui::redraw::styled_plain(t);
    let mut step = |keys: &str, ui: &mut nvim_ui::ui::UiState| {
        nvim.send_input(keys).unwrap();
        drain(&rx, ui, &mut pending, 300);
    };

    step("qq", &mut ui);
    assert!(
        text(&ui.showmode).contains("recording @q"),
        "{:?}",
        ui.showmode
    );
    step("i", &mut ui);
    assert!(text(&ui.showmode).contains("INSERT"), "{:?}", ui.showmode);
    step("<Esc>q2", &mut ui);
    assert_eq!(text(&ui.showcmd).trim(), "2");
    step("<Esc>/ab<CR>", &mut ui);
    assert!(ui.search_count().is_some(), "search count sent");

    step(":set noshowmode noshowcmd shortmess+=S<CR>qq", &mut ui);
    assert!(
        text(&ui.showmode).contains("recording @q"),
        "{:?}",
        ui.showmode
    );
    step("i", &mut ui);
    assert!(!text(&ui.showmode).contains("INSERT"), "{:?}", ui.showmode);
    step("<Esc>q2", &mut ui);
    assert_eq!(text(&ui.showcmd).trim(), "", "{:?}", ui.showcmd);
    ui.messages.clear();
    step("<Esc>n", &mut ui);
    assert!(ui.search_count().is_none(), "{:?}", ui.messages);
}

/// A toast cut to its last lines says to press `g<` for the rest (#213):
/// for every kind of long output a typed command can print, `g<` brings
/// back all of it, where `:messages` leaves out `:!` and `:echo` output.
#[test]
fn g_less_than_shows_all_of_every_kind_of_long_output() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(80, 30, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pending = Vec::new();
    // Feeds `ui` until `done`, then `settle` milliseconds more.
    let mut pump = |ui: &mut nvim_ui::ui::UiState,
                    settle: u64,
                    done: &dyn Fn(&nvim_ui::ui::UiState) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            drain(&rx, ui, &mut pending, 20);
            if done(ui) {
                drain(&rx, ui, &mut pending, settle);
                return;
            }
        }
        panic!("timed out; messages={:?}", ui.messages);
    };
    pump(&mut ui, 0, &|ui| !ui.grids.is_empty());
    let mut cases = vec![
        ("echo", r#":echo join(range(1, 60), "\n")<CR>"#),
        (
            "lua_print",
            r":lua print(table.concat(vim.fn.range(1, 60), '\n'))<CR>",
        ),
        // An error over many lines, with Lua's traceback after it.
        (
            "lua_error",
            r":lua error(table.concat(vim.fn.range(1, 60), '\n'))<CR>",
        ),
        // A listing, sent a line at a time and merged into one toast.
        ("list_cmd", ":highlight<CR>"),
    ];
    if cfg!(unix) {
        // The command and its output, in one toast.
        cases.push(("shell_cmd", ":!seq 1 60<CR>"));
    }
    for (kind, cmd) in cases {
        ui.messages.clear();
        nvim.send_input(cmd).unwrap();
        // Waits a little more for the rest of a listing.
        pump(&mut ui, 200, &|ui| {
            ui.messages
                .iter()
                .any(|m| m.kind == kind && m.content.lines() > 50)
        });
        let toast = ui.messages.iter().find(|m| m.kind == kind).unwrap();
        let toast = toast.content.plain();
        let shown = ui.message_history_serial;
        nvim.send_input("<Esc>g<lt>").unwrap();
        pump(&mut ui, 0, &|ui| ui.message_history_serial > shown);
        let history = ui.message_history.take().unwrap();
        let again: String = history.iter().map(|(_, t)| t.plain()).collect();
        assert_eq!(again.trim_end(), toast.trim_end(), "{cmd}");
        nvim.send_input("<Esc>").unwrap();
    }
}

/// Save a session of `layout` (Ex commands) laid out at 199x50, as the
/// last launch's window had it, to a new file named for `name`.
fn saved_session(name: &str, layout: &str) -> Option<std::path::PathBuf> {
    let (nvim, _rx) = spawn()?;
    block_on(nvim.ui_attach(199, 50, &UiOptions::default())).expect("ui_attach");
    let file = temp_dir().join(format!("neovim-gpui-{name}-{}.vim", std::process::id()));
    let code = "local layout, file = ... vim.cmd(layout) vim.cmd.mksession({ file, bang = true })";
    block_on(nvim.exec_lua(
        code,
        vec![layout.into(), file.to_string_lossy().as_ref().into()],
    ))
    .expect("mksession");
    Some(file)
}

/// Start Neovim at 199x50, as #210 starts it at the last launch's size,
/// running `startup` (`--cmd`), and wait until its startup is over. Also
/// whether it said a session was loaded.
fn start_at_last_size(startup: &str) -> (Neovim, bool) {
    let config = SpawnConfig {
        args: ["--clean", "-n", "--cmd", startup].map(Into::into).to_vec(),
        ..Default::default()
    };
    let (nvim, rx) = Neovim::spawn(&config).expect("spawn");
    let info = block_on(nvim.get_api_info()).expect("api info");
    block_on(nvim.install_config_hook(info.channel_id)).expect("hook");
    block_on(nvim.ui_attach(199, 50, &UiOptions::default())).expect("ui_attach");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut session = false;
    let mut entered = false;
    // The first screen comes after VimEnter and UIEnter.
    while !entered {
        assert!(Instant::now() < deadline, "startup never finished");
        match rx.try_recv() {
            Ok(n) if n.method == nvim_ui::SESSION_NOTIFICATION => session = true,
            Ok(n) if n.method == "redraw" => {
                entered |= n.redraw.contains(&RedrawEvent::Flush)
                    && lua(&nvim, "return vim.v.vim_did_enter") == 1.into();
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    // Anything sent before the first screen's flush is in by now.
    while let Ok(n) = rx.try_recv() {
        session |= n.method == nvim_ui::SESSION_NOTIFICATION;
    }
    (nvim, session)
}

fn widths(nvim: &Neovim) -> Vec<i64> {
    let code = "local w = {} for i, win in ipairs(vim.api.nvim_tabpage_list_wins(0)) do \
                w[i] = vim.api.nvim_win_get_width(win) end return w";
    let got = lua(nvim, code);
    got.as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect()
}

fn heights(nvim: &Neovim) -> Vec<i64> {
    let code = "local h = {} for i, win in ipairs(vim.api.nvim_tabpage_list_wins(0)) do \
                h[i] = vim.api.nvim_win_get_height(win) end return h";
    let got = lua(nvim, code);
    got.as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect()
}

#[test]
fn a_session_restored_at_vim_enter_keeps_its_proportions_at_another_size() {
    let Some(file) = saved_session("three", "vsplit | vsplit | wincmd =") else {
        return;
    };
    let file = file.to_string_lossy().into_owned();
    // A nested VimEnter autocmd, as session plugins use, and one that
    // isn't (no SessionLoadPost then).
    for nested in ["++nested", ""] {
        let (nvim, session) =
            start_at_last_size(&format!("autocmd VimEnter * {nested} source {file}"));
        assert!(session, "{nested}: the session was reported");
        assert_eq!(widths(&nvim), [66, 66, 65]);
        // The window manager gave the window 160 columns this time.
        block_on(nvim.ui_try_resize_keeping_proportions(160, 50)).expect("resize");
        assert_eq!(widths(&nvim), [53, 53, 52], "{nested}");
        // A later resize is left to Neovim.
        block_on(nvim.ui_try_resize(150, 50)).expect("resize");
        assert_eq!(widths(&nvim), [53, 53, 42], "{nested}");
    }
    // What happened before: the last window took the difference.
    let (nvim, _) = start_at_last_size(&format!("autocmd VimEnter * ++nested source {file}"));
    block_on(nvim.ui_try_resize(160, 50)).expect("resize");
    assert_eq!(widths(&nvim), [66, 66, 26]);
    let _ = std::fs::remove_file(file);
}

#[test]
fn a_restored_session_keeps_stacked_fixed_and_other_tab_page_sizes() {
    // Tab 1: a fixed 30-column side split, and two stacked windows.
    // Tab 2: three equal stacked windows.
    let layout = "set sessionoptions+=localoptions | vsplit | wincmd h | vertical resize 30 | setlocal winfixwidth | wincmd l \
                  | split | resize 30 \
                  | tabnew | split | split | wincmd = | tabfirst";
    let Some(file) = saved_session("nested", layout) else {
        return;
    };
    let file = file.to_string_lossy().into_owned();
    let (nvim, session) = start_at_last_size(&format!("autocmd VimEnter * ++nested source {file}"));
    assert!(session);
    assert_eq!(widths(&nvim), [30, 168, 168]);
    let before = heights(&nvim);
    let tall = lua(
        &nvim,
        "local h = {} for i, w in ipairs(vim.api.nvim_tabpage_list_wins(2)) do \
         h[i] = vim.api.nvim_win_get_height(w) end return h",
    );
    block_on(nvim.ui_try_resize_keeping_proportions(160, 70)).expect("resize");
    // The side split keeps its width; the stacked windows share 20 more
    // rows in proportion to theirs.
    assert_eq!(widths(&nvim), [30, 129, 129]);
    let after = heights(&nvim);
    assert_eq!(after[0], before[0] + 20);
    let share = |h: i64| h * (before[1] + before[2] + 20) / (before[1] + before[2]);
    assert!(
        (after[1] - share(before[1])).abs() <= 1,
        "{before:?} -> {after:?}"
    );
    assert_eq!(after[1] + after[2], before[1] + before[2] + 20);
    // The other tab page, once entered.
    lua(&nvim, "vim.cmd('tabnext')");
    let got = heights(&nvim);
    let tall: Vec<i64> = tall
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();
    assert_eq!(got.iter().sum::<i64>(), tall.iter().sum::<i64>() + 20);
    let (old, new) = (tall.iter().sum::<i64>(), got.iter().sum::<i64>());
    for (t, g) in tall.iter().zip(&got) {
        assert!((g - t * new / old).abs() <= 1, "{tall:?} -> {got:?}");
    }
    let _ = std::fs::remove_file(file);
}

#[test]
fn no_session_is_reported_without_one() {
    if spawn().is_none() {
        return;
    }
    let (_nvim, session) = start_at_last_size("let g:plain = 1");
    assert!(!session);
}

/// #293: `:connect` attaches once, so the server fires `UIEnter` once (and
/// `UILeave` not at all), even when it has a helper UI redraw the windows
/// first (Neovim before 0.13): a config that sets up its GUI part on
/// `UIEnter` runs it once.
#[cfg(unix)]
#[test]
fn connecting_fires_ui_enter_once() {
    let count = "lua vim.g.enter, vim.g.leave = 0, 0 \
        vim.api.nvim_create_autocmd('UIEnter', { callback = function() vim.g.enter = vim.g.enter + 1 end }) \
        vim.api.nvim_create_autocmd('UILeave', { callback = function() vim.g.leave = vim.g.leave + 1 end })";
    let Some(server) = listen("uienter", &["--cmd", count]) else {
        return;
    };
    let addr = server.1.to_str().unwrap();
    let (nvim, _rx) = Neovim::connect(addr).expect("connect");
    assert!(nvim.drawn_before(), "a server we connected to");
    // As the app attaches.
    let info = block_on(nvim.get_api_info()).unwrap();
    block_on(nvim.install_config_hook(info.channel_id)).unwrap();
    let version = info.version;
    block_on(nvim.ui_attach_shared(60, 16, &UiOptions::default(), version)).unwrap();
    let counts = lua(
        &nvim,
        "return { vim.g.enter, vim.g.leave, vim.o.eventignore }",
    );
    assert_eq!(
        counts,
        rmpv::Value::Array(vec![1.into(), 0.into(), "".into()]),
        "UIEnter, UILeave and 'eventignore' after attaching (Neovim {version})"
    );
}

/// #295: when the helper UI that has a server before Neovim 0.13 redraw
/// its windows can't connect, `:connect` still attaches, and
/// 'eventignore' is put back as it was straight away, not after the
/// timeout Neovim keeps in case our own connection drops.
#[cfg(unix)]
#[test]
fn a_failed_helper_ui_puts_eventignore_back() {
    let Some(server) = listen("helper-fails", &["--cmd", "set eventignore=FileType"]) else {
        return;
    };
    // Connect through a link to the socket, then remove the link: our
    // connection stays, and the helper's, to the same address, fails.
    let link = server.1.with_file_name("link.sock");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&server.1, &link).unwrap();
    let (nvim, _rx) = Neovim::connect(link.to_str().unwrap()).expect("connect");
    std::fs::remove_file(&link).unwrap();
    let info = block_on(nvim.get_api_info()).unwrap();
    let version = info.version;
    if (version.major, version.minor) >= (0, 13) {
        eprintln!("skipping: Neovim {version} draws a new UI's windows without a helper");
        return;
    }
    block_on(nvim.install_config_hook(info.channel_id)).unwrap();
    block_on(nvim.ui_attach_shared(60, 16, &UiOptions::default(), version))
        .expect("attached, though the helper failed");
    assert_eq!(
        lua(
            &nvim,
            "return { vim.o.eventignore, #vim.api.nvim_list_uis() }"
        ),
        rmpv::Value::Array(vec!["FileType".into(), 1.into()]),
        "'eventignore' put back, and only our UI attached"
    );
}

/// #294: after a window detaches, the next one to attach to the same
/// server gets its panels and layout too, though the config set them up
/// for the first one and doesn't again.
#[cfg(unix)]
#[test]
fn reattaching_to_a_server_brings_its_panels_back() {
    let Some(server) = listen("panels", &[]) else {
        return;
    };
    let addr = server.1.to_str().unwrap();
    // What each window hears of the panel: its widget op, and the layout.
    let attach = || {
        let (nvim, rx) = Neovim::connect(addr).expect("connect");
        let info = block_on(nvim.get_api_info()).unwrap();
        block_on(nvim.install_config_hook(info.channel_id)).unwrap();
        let version = info.version;
        block_on(nvim.ui_attach_shared(60, 16, &UiOptions::default(), version)).unwrap();
        (nvim, rx)
    };
    let heard = |rx: &async_channel::Receiver<Notification>| {
        let (mut widget, mut layout) = (false, false);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !(widget && layout) {
            match rx.try_recv() {
                Ok(n) if n.method == nvim_ui::UI_NOTIFICATION => {
                    let Some(rmpv::Value::Array(ops)) = n.params.first() else {
                        continue;
                    };
                    for op in ops {
                        let field = |k: &str| {
                            op.as_map()
                                .and_then(|m| m.iter().find(|(key, _)| key.as_str() == Some(k)))
                                .and_then(|(_, v)| v.as_str())
                                .map(str::to_owned)
                        };
                        match field("op").as_deref() {
                            Some("widget") if field("id").as_deref() == Some("panel") => {
                                widget = true
                            }
                            Some("layout") => layout = true,
                            _ => {}
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        (widget, layout)
    };

    let (first, rx) = attach();
    lua(
        &first,
        r#"local gui = require("neovim_gpui")
        gui.widget({ id = "panel", title = "Panel" }):set({ t = "text", text = "hi" })
        gui.layout({ left = { "panel" } })"#,
    );
    assert_eq!(heard(&rx), (true, true), "the first window");
    first.ui_detach().unwrap();
    drop((first, rx));

    let (_next, rx) = attach();
    assert_eq!(heard(&rx), (true, true), "the next window");
}

/// Neovim 0.12 gives every message an id (#339): a repeated error is still
/// one toast with a count, a command's output lines still one toast, and a
/// plugin's `nvim_echo` with the id of a shown message replaces it.
#[test]
fn messages_with_neovim_ids_still_merge() {
    let Some((nvim, rx)) = spawn() else { return };
    block_on(nvim.ui_attach(80, 24, &UiOptions::default())).expect("ui_attach");
    let mut ui = nvim_ui::ui::UiState::new();
    let mut pending = Vec::new();
    drain(&rx, &mut ui, &mut pending, 300);
    let mut step = |keys: &str, ui: &mut nvim_ui::ui::UiState| {
        nvim.send_input(keys).unwrap();
        drain(&rx, ui, &mut pending, 300);
    };
    step("/nomatch<CR>", &mut ui);
    step("n", &mut ui);
    step("n", &mut ui);
    let errors: Vec<_> = ui.messages.iter().filter(|m| m.kind == "emsg").collect();
    assert_eq!(errors.len(), 1, "{:?}", ui.messages);
    assert!(errors[0].id.is_some(), "Neovim sent no id");
    assert_eq!(errors[0].count, 3);

    ui.messages.clear();
    step(":lua for i=1,30 do print(i) end<CR>", &mut ui);
    assert_eq!(ui.messages.len(), 1, "{:?}", ui.messages);
    assert_eq!(ui.messages[0].content.lines(), 30);

    step("<Esc>", &mut ui);
    ui.messages.clear();
    step(
        ":lua local id = vim.api.nvim_echo({{'one'}}, false, {}); \
         vim.api.nvim_echo({{'two'}}, false, {id = id})<CR>",
        &mut ui,
    );
    assert_eq!(ui.messages.len(), 1, "{:?}", ui.messages);
    assert!(ui.messages[0].content.plain_eq("two"));
}
