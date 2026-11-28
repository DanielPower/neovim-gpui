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
