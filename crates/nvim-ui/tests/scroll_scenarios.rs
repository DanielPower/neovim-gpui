//! Scrolling scenarios played against a real Neovim, frame by frame.
//!
//! Each scenario feeds trackpad gestures (with momentum) or wheel notches to
//! the [`Scroller`], as the app does, with Neovim's answers delayed by a
//! simulated latency. After every frame it reads back what would be drawn
//! (the same [`WindowScroll::draw`] the renderer uses) and checks it against
//! the buffer: every visible cell must be the right character for one
//! consistent position, rows in order, nothing torn or scrambled. It also
//! tracks that position over time, so jumps, stalls and drift on the other
//! axis show up.
//!
//! [`WindowScroll::draw`]: nvim_ui::scroll::WindowScroll::draw
//!
//! Run with `--nocapture` to see each scenario's timeline.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use futures::executor::block_on;
use nvim_ui::gesture::{Axis, Phase, ScrollRequest, Scroller};
use nvim_ui::redraw::{GridId, Handle, RedrawEvent};
use nvim_ui::ui::UiState;
use nvim_ui::{Neovim, Notification, SpawnConfig, UiOptions};

const FRAME: Duration = Duration::from_millis(8);
const WIDTH: u64 = 60;
/// The number column: three digits and a space.
const TEXTOFF: usize = 4;
const HEIGHT: u64 = 20;
const ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// The character at display column `col` of 0-based line `line`: each line
/// is a different rotation, so rows and columns can be told apart.
fn content(line: usize, col: usize) -> char {
    ALPHABET[(col + line * 7) % ALPHABET.len()] as char
}

fn line_text(line: usize, len: usize) -> String {
    (0..len).map(|c| content(line, c)).collect()
}

/// One scroll event: `down` rows and `right` columns.
#[derive(Clone, Copy, Debug)]
struct Input {
    at: Duration,
    down: f32,
    right: f32,
    precise: bool,
    phase: Phase,
}

/// A trackpad swipe starting at `at`: `rows`/`cols` while the fingers move
/// for `ms`, then momentum carrying on (decaying) if `momentum`.
fn swipe(at: Duration, rows: f32, cols: f32, ms: u64, momentum: bool) -> Vec<Input> {
    let ev = |at, down, right, phase| Input {
        at,
        down,
        right,
        precise: true,
        phase,
    };
    let mut out = vec![ev(at, 0.0, 0.0, Phase::Started)];
    let steps = (ms / 8).max(1);
    let mut t = at + FRAME;
    for _ in 0..steps {
        // A little drift on the other axis, as real swipes have.
        let drift = 0.03;
        out.push(ev(
            t,
            rows / steps as f32 + cols.signum() * drift,
            cols / steps as f32 + rows.signum() * drift,
            Phase::Moved,
        ));
        t += FRAME;
    }
    out.push(ev(t, 0.0, 0.0, Phase::Ended));
    if momentum {
        let (mut v, mut h) = (rows / steps as f32, cols / steps as f32);
        while v.abs() > 0.01 || h.abs() > 0.01 {
            t += FRAME;
            v *= 0.92;
            h *= 0.92;
            out.push(ev(t, v, h, Phase::Moved));
        }
    }
    out
}

/// `n` wheel notches (3 rows or 6 columns each) every 30ms from `at`.
fn notches(at: Duration, n: i32, axis: Axis) -> Vec<Input> {
    (0..n.abs())
        .map(|i| {
            let step = n.signum() as f32;
            Input {
                at: at + Duration::from_millis(30 * i as u64),
                down: if axis == Axis::Vertical {
                    3.0 * step
                } else {
                    0.0
                },
                right: if axis == Axis::Horizontal {
                    6.0 * step
                } else {
                    0.0
                },
                precise: false,
                phase: Phase::Moved,
            }
        })
        .collect()
}

fn opt(v: Option<f32>) -> String {
    v.map_or("-".into(), |v| format!("{v:.2}"))
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

enum Arrival {
    Note(Notification),
}

#[derive(Clone, Copy, Debug, Default)]
struct Frame {
    t: Duration,
    /// The (fractional) 0-based line at the top of the view, as drawn.
    top: Option<f32>,
    /// The (fractional) display column at the left of the text area.
    left: Option<f32>,
    /// Cells that should show text but show nothing.
    gaps: usize,
    /// Input this frame.
    down: f32,
    right: f32,
    /// Where the scroll is headed (top and left), from its own state.
    aim: (Option<f32>, Option<f32>),
}

struct Sim {
    nvim: Neovim,
    rx: async_channel::Receiver<Notification>,
    ui: UiState,
    pending: Vec<RedrawEvent>,
    scroller: Scroller,
    base: Instant,
    t: Duration,
    latency: Duration,
    queue: VecDeque<(Duration, Arrival)>,
    lines: Vec<String>,
    grid: GridId,
    win: Handle,
    frames: Vec<Frame>,
    errors: Vec<String>,
    /// Lines wrap (no number column): check rows as screen rows.
    wrapped: bool,
}

impl Sim {
    /// A window showing `lines`, with 'nowrap' and line numbers.
    fn new(lines: Vec<String>, latency: Duration, setup: &str) -> Option<Sim> {
        let config = SpawnConfig {
            args: ["--clean", "-n"].map(Into::into).to_vec(),
            ..Default::default()
        };
        let (nvim, rx) = match Neovim::spawn(&config) {
            Ok(x) => x,
            Err(err) => {
                eprintln!("skipping: {err}");
                return None;
            }
        };
        let info = block_on(nvim.get_api_info()).expect("api info");
        block_on(nvim.install_config_hook(info.channel_id)).expect("hook");
        block_on(nvim.ui_attach(WIDTH, HEIGHT, &UiOptions::default())).expect("attach");
        let values: Vec<rmpv::Value> = lines.iter().map(|l| l.as_str().into()).collect();
        block_on(nvim.exec_lua(
            "vim.api.nvim_buf_set_lines(0, 0, -1, false, ...)",
            vec![rmpv::Value::Array(values)],
        ))
        .unwrap();
        block_on(nvim.command(&format!("set nowrap number | {setup}"))).unwrap();
        let mut sim = Sim {
            nvim,
            rx,
            ui: UiState::new(),
            pending: Vec::new(),
            scroller: Scroller::default(),
            base: Instant::now(),
            t: Duration::ZERO,
            latency,
            queue: VecDeque::new(),
            lines,
            grid: 0,
            win: Handle(0),
            frames: Vec::new(),
            errors: Vec::new(),
            wrapped: false,
        };
        sim.settle_real(400);
        let (&grid, win) = sim
            .ui
            .scroll
            .iter()
            .find_map(|(g, s)| s.win.map(|w| (g, w)))
            .expect("window");
        sim.grid = grid;
        sim.win = win;
        Some(sim)
    }

    /// Apply everything Neovim sends for `ms` of real time, at once.
    fn settle_real(&mut self, ms: u64) {
        let deadline = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < deadline {
            match self.rx.try_recv() {
                Ok(n) => self.deliver(Arrival::Note(n)),
                Err(_) => std::thread::sleep(Duration::from_millis(2)),
            }
        }
    }

    fn deliver(&mut self, arrival: Arrival) {
        match arrival {
            Arrival::Note(n) if n.method == "redraw" => {
                self.pending.extend(n.redraw);
                if let Some(end) = self.pending.iter().rposition(|e| *e == RedrawEvent::Flush) {
                    let rest = self.pending.split_off(end + 1);
                    for e in std::mem::replace(&mut self.pending, rest) {
                        self.ui.apply(e);
                    }
                }
            }
            Arrival::Note(n) if n.method == nvim_ui::SCROLLED_NOTIFICATION => {
                let sc = nvim_ui::decode_scrolled(&n.params).unwrap();
                if !self.pending.is_empty() {
                    self.errors
                        .push(format!("{:?}: scroll reported mid-redraw", self.t));
                }
                self.ui.scrolled(sc);
            }
            Arrival::Note(n) if n.method == nvim_ui::VIEW_NOTIFICATION => {
                let (win, leftcol, max) = nvim_ui::decode_view(&n.params).unwrap();
                self.ui.window_view(win, leftcol, max);
            }
            Arrival::Note(_) => {}
        }
    }

    /// Everything Neovim has sent so far arrives after the latency.
    fn collect(&mut self) {
        while let Ok(n) = self.rx.try_recv() {
            self.queue
                .push_back((self.t + self.latency, Arrival::Note(n)));
        }
    }

    fn run(&mut self, r: ScrollRequest) {
        let done = match r.axis {
            Axis::Vertical => block_on(self.nvim.scroll_window(r.win, r.amount)).unwrap(),
            Axis::Horizontal => {
                block_on(self.nvim.scroll_window_sideways(r.win, r.amount))
                    .unwrap()
                    .0
            }
        };
        if std::env::var_os("SCROLL_TRACE").is_some() {
            println!("{:?}: {:?} {} -> {done}", self.t, r.axis, r.amount);
        }
        self.collect();
    }

    /// Play `inputs` and then `quiet` more time with no input.
    fn play(&mut self, inputs: &[Input], quiet: Duration) {
        let end = inputs.iter().map(|i| i.at).max().unwrap_or_default() + quiet;
        let start = self.t;
        while self.t < start + end {
            let now = self.base + self.t;
            while self.queue.front().is_some_and(|(due, _)| *due <= self.t) {
                let (_, a) = self.queue.pop_front().unwrap();
                self.deliver(a);
            }
            let mut requests = Vec::new();
            let (mut down, mut right) = (0.0, 0.0);
            for i in inputs
                .iter()
                .filter(|i| i.at + start >= self.t && i.at + start < self.t + FRAME)
            {
                down += i.down;
                right += i.right;
                requests.extend(self.scroller.scroll(
                    &mut self.ui,
                    now,
                    (self.grid, self.win),
                    (i.down, i.right),
                    i.precise,
                    i.phase,
                ));
            }
            requests.extend(self.scroller.tick(&mut self.ui, now));
            for r in requests {
                self.run(r);
            }
            // Give Neovim a moment for redraws and autocommands.
            block_on(self.nvim.exec_lua("return 1", vec![])).unwrap();
            std::thread::sleep(Duration::from_millis(1));
            self.collect();
            self.ui.advance_scroll(FRAME.as_secs_f32());
            let mut frame = self.check();
            frame.down = down;
            frame.right = right;
            self.frames.push(frame);
            self.t += FRAME;
        }
    }

    /// Read back what's drawn and check it against the buffer.
    fn check(&mut self) -> Frame {
        if self.wrapped {
            return self.check_wrapped();
        }
        let mut frame = Frame {
            t: self.t,
            ..Default::default()
        };
        let s = &self.ui.scroll[&self.grid];
        let g = &self.ui.grids[&self.grid];
        let d = s.draw(g);
        let (top, bot) = s.region();
        let textoff = TEXTOFF;
        // Rows as drawn: y, then the cells fixed at the left (number column)
        // and the text with the column it starts at.
        type Row = (f32, Vec<char>, Vec<char>, f32);
        let text = |cells: &[nvim_ui::ui::Cell]| -> Vec<char> {
            cells
                .iter()
                .map(|c| c.text.chars().next().unwrap_or(' '))
                .collect()
        };
        let rows: Vec<Row> = if d.moving.is_empty() {
            (top..bot)
                .map(|r| (r as f32, Vec::new(), text(g.row(r)), 0.0))
                .collect()
        } else {
            d.moving
                .iter()
                .map(|r| (r.y, text(r.prefix), text(&r.text), r.x))
                .collect()
        };
        // The character drawn at screen column `c` (a cell's middle) of a row.
        let at = |row: &Row, c: f32| -> Option<char> {
            if (c as usize) < row.1.len() {
                return Some(row.1[c as usize]);
            }
            let i = (c - row.3).floor();
            (i >= 0.0).then(|| row.2.get(i as usize).copied()).flatten()
        };
        // Columns repeat every 62 characters: read them near where the scroll
        // state says the view is (only to pick among those; what's drawn is
        // still checked on its own).
        let prev_left =
            s.h.view()
                .map(|(l, _)| l as f32 - s.h.offset)
                .or(self.frames.last().and_then(|f| f.left));
        let mut top_est: Option<f32> = None;
        let mut left_est: Option<f32> = None;
        for k in top..bot {
            let ys = k as f32 + 0.5;
            let Some(row) = rows.iter().find(|r| r.0 <= ys && ys < r.0 + 1.0) else {
                frame.gaps += WIDTH as usize - textoff;
                continue;
            };
            let y = row.0;
            let prefix: String = (0..textoff)
                .filter_map(|c| at(row, c as f32 + 0.5))
                .collect();
            let Ok(number) = prefix.trim().parse::<usize>() else {
                continue; // Past the end of the buffer.
            };
            let line = number - 1;
            let t = line as f32 - (y - top as f32);
            match top_est {
                None => top_est = Some(t),
                Some(t0) if (t0 - t).abs() > 0.01 => self.errors.push(format!(
                    "{:?}: row {k} shows line {number}, out of step (top {t0} vs {t})",
                    self.t
                )),
                _ => {}
            }
            let len = self.lines[line].chars().count();
            for j in 0..(WIDTH as usize - textoff) {
                let xs = textoff as f32 + j as f32 + 0.5;
                let drawn = at(row, xs);
                // Where the drawn cell's left edge is, relative to the text area.
                let screen_col = if (xs as usize) < row.1.len() {
                    xs.floor() - textoff as f32
                } else {
                    row.3 + (xs - row.3).floor() - textoff as f32
                };
                if left_est.is_none()
                    && let Some(ch) = drawn
                    && let Some(p) = ALPHABET.iter().position(|&a| a as char == ch)
                {
                    // Columns repeat every 62: take the one nearest last frame.
                    let n = ALPHABET.len() as i64;
                    let base = (p as i64 - (line as i64 * 7)).rem_euclid(n);
                    let guess = prev_left.unwrap_or(0.0) + screen_col;
                    let k = ((guess - base as f32) / n as f32).round() as i64;
                    let col = base + k.max(0) * n;
                    left_est = Some(col as f32 - screen_col);
                }
                let Some(left) = left_est else { continue };
                let col = (left + screen_col).round() as i64;
                let want = if col >= 0 && (col as usize) < len {
                    content(line, col as usize)
                } else {
                    ' '
                };
                match drawn {
                    None if want != ' ' => {
                        frame.gaps += 1;
                        if std::env::var_os("SCROLL_TRACE").is_some() {
                            println!(
                                "gap {:?} row {k} line {line} col {col} screen {screen_col} y {y}",
                                self.t
                            );
                        }
                    }
                    Some(ch) if ch != want => {
                        self.errors.push(format!(
                            "{:?}: row {k} (line {number}) column {j}: drew {ch:?}, want {want:?} \
                             (col {col}, left {left})",
                            self.t
                        ));
                        break;
                    }
                    _ => {}
                }
            }
        }
        frame.top = top_est;
        frame.left = left_est;
        let s = &self.ui.scroll[&self.grid];
        frame.aim = (
            s.viewport.map(|v| v.topline as f32 - s.target()),
            s.h.view().map(|(l, _)| l as f32 - s.h.target()),
        );
        frame
    }

    /// Read back what's drawn with wrapped lines and check it: every row in
    /// the region shows a screen row of the buffer, all for one (fractional)
    /// top row, counted in screen rows from the start of the buffer.
    fn check_wrapped(&mut self) -> Frame {
        let mut frame = Frame {
            t: self.t,
            ..Default::default()
        };
        let width = WIDTH as usize;
        let s = &self.ui.scroll[&self.grid];
        let g = &self.ui.grids[&self.grid];
        let d = s.draw(g);
        let (top, bot) = s.region();
        let text = |cells: &[nvim_ui::ui::Cell]| -> Vec<char> {
            cells
                .iter()
                .map(|c| c.text.chars().next().unwrap_or(' '))
                .collect()
        };
        let rows: Vec<(f32, Vec<char>)> = if d.moving.is_empty() {
            (top..bot).map(|r| (r as f32, text(g.row(r)))).collect()
        } else {
            d.moving.iter().map(|r| (r.y, text(&r.text))).collect()
        };
        // Screen row `i` of the buffer: a slice of its line, padded.
        let screen_row = |i: usize| -> Vec<char> {
            let (line, seg) = (i / WRAP_ROWS, i % WRAP_ROWS);
            let mut out: Vec<char> = (seg * width..(seg + 1) * width)
                .map(|c| if c < WRAP_LEN { content(line, c) } else { ' ' })
                .collect();
            out.truncate(width);
            out
        };
        // 'smoothscroll' marks a line shown from part way with "<<<", and
        // 'display' "lastline" one cut off at the bottom with "@@@".
        let matches = |drawn: &[char], want: &[char]| {
            drawn.len() >= width
                && (0..width).all(|c| {
                    drawn[c] == want[c]
                        || (c < 3 && drawn[c] == '<')
                        || (c >= width - 3 && drawn[c] == '@')
                })
        };
        let prev = self.frames.last().and_then(|f| f.top).unwrap_or(0.0);
        let total = self.lines.len() * WRAP_ROWS;
        let mut top_est: Option<f32> = None;
        for k in top..bot {
            let ys = k as f32 + 0.5;
            let Some((y, drawn)) = rows.iter().find(|r| r.0 <= ys && ys < r.0 + 1.0) else {
                frame.gaps += width;
                continue;
            };
            let offset = y - top as f32;
            let found = match top_est {
                Some(t) => {
                    let i = (t + offset).round();
                    (i >= 0.0 && (i as usize) < total && matches(drawn, &screen_row(i as usize)))
                        .then_some(t)
                }
                // Rows repeat every so often: take the one nearest last frame.
                None => (0..total)
                    .filter(|&i| matches(drawn, &screen_row(i)))
                    .map(|i| i as f32 - offset)
                    .min_by(|a, b| (a - prev).abs().total_cmp(&(b - prev).abs())),
            };
            match found {
                Some(t) => top_est = Some(t),
                None => {
                    self.errors.push(format!(
                        "{:?}: row {k} shows {:?}, not row {:?}",
                        self.t,
                        drawn.iter().collect::<String>(),
                        top_est.map(|t| t + offset)
                    ));
                    break;
                }
            }
        }
        frame.top = top_est;
        frame
    }

    /// Neovim's topline (1-based) and skipcol.
    fn neovim_skipcol(&self) -> (i64, i64) {
        let v = block_on(self.nvim.exec_lua(
            "local v = vim.api.nvim_win_call(..., vim.fn.winsaveview) return { v.topline, v.skipcol }",
            vec![self.win.0.into()],
        ))
        .unwrap();
        let a = v.as_array().unwrap();
        (a[0].as_i64().unwrap(), a[1].as_i64().unwrap())
    }

    /// Neovim's own topline (0-based) and leftcol.
    fn neovim_view(&self) -> (f32, f32) {
        let v = block_on(self.nvim.exec_lua(
            "local v = vim.api.nvim_win_call(..., vim.fn.winsaveview) return { v.topline - 1, v.leftcol }",
            vec![self.win.0.into()],
        ))
        .unwrap();
        let a = v.as_array().unwrap();
        (a[0].as_i64().unwrap() as f32, a[1].as_i64().unwrap() as f32)
    }

    /// Print the timeline and fail on errors.
    fn report(&self, name: &str) {
        println!("== {name}");
        for f in &self.frames {
            println!(
                "{:>5}ms in ({:>6.2},{:>6.2}) top {:>8} (aim {:>8}) left {:>8} (aim {:>8}) gaps {}",
                f.t.as_millis(),
                f.down,
                f.right,
                opt(f.top),
                opt(f.aim.0),
                opt(f.left),
                opt(f.aim.1),
                f.gaps
            );
        }
        assert!(
            self.errors.is_empty(),
            "{name}: {} errors, first: {:#?}",
            self.errors.len(),
            &self.errors[..self.errors.len().min(5)]
        );
    }

    /// At rest: nothing shifted, drawn where Neovim is.
    fn assert_at_rest(&self, name: &str) {
        let s = &self.ui.scroll[&self.grid];
        assert!(
            s.vertical_idle() && s.h.is_idle(),
            "{name}: still moving at the end"
        );
        let f = self.frames.last().unwrap();
        let (top, left) = self.neovim_view();
        assert_eq!(f.top, Some(top), "{name}: drawn top vs Neovim");
        assert_eq!(f.left, Some(left), "{name}: drawn left vs Neovim");
    }

    /// Frames in `[from, to)`.
    fn span(&self, from: Duration, to: Duration) -> impl Iterator<Item = &Frame> {
        self.frames.iter().filter(move |f| f.t >= from && f.t < to)
    }

    /// The view follows where the scroll is headed: each frame it moves no
    /// further than that moved, plus part of the way it was behind (an
    /// ease, not a jump), and never past it.
    fn assert_no_jumps(&self, name: &str) {
        type Pick = fn(&Frame) -> (Option<f32>, Option<f32>);
        let axes: [(&str, Pick); 2] = [
            ("top", |f| (f.top, f.aim.0)),
            ("left", |f| (f.left, f.aim.1)),
        ];
        for (axis, pick) in axes {
            // Compare each frame with the last one where the position could
            // be read (an empty view can't be), so a snap across frames
            // with nothing on screen is caught too.
            let mut last: Option<(usize, f32, f32)> = None;
            let mut aim_moved = 0.0;
            let mut prev_aim: Option<f32> = None;
            for (j, b) in self.frames.iter().enumerate() {
                let (y, aim_b) = pick(b);
                if let (Some(p), Some(a)) = (prev_aim, aim_b) {
                    aim_moved += (a - p).abs();
                }
                prev_aim = aim_b;
                let (Some(y), Some(aim_b)) = (y, aim_b) else {
                    continue;
                };
                if let Some((i, x, aim_a)) = last {
                    let k = (j - i) as i32;
                    let moved = y - x;
                    let behind = aim_a - x;
                    // Easing covers at most half of what's left per frame.
                    let allowed =
                        aim_moved + (1.0 - 0.5f32.powi(k)) * behind.abs() + 0.3 * k as f32;
                    assert!(
                        moved.abs() <= allowed,
                        "{name}: {axis} jumped {moved:.2} at {:?} over {k} frames \
                         (aim {aim_a:.2} -> {aim_b:.2}, was at {x:.2})",
                        b.t
                    );
                    let crossed = (x - aim_b).signum() != (y - aim_b).signum();
                    assert!(
                        // Following the fingers may cross an aim that jumps
                        // (turning round while catching up); easing must not.
                        !(crossed && moved.abs() > aim_moved + 0.01 && (y - aim_b).abs() > 0.3),
                        "{name}: {axis} went past where it was headed at {:?} \
                         ({x:.2} -> {y:.2}, aim {aim_b:.2})",
                        b.t
                    );
                }
                last = Some((j, y, aim_b));
                aim_moved = 0.0;
            }
        }
    }

    /// The first frame at or after `from` where `pick` changes.
    fn first_move(&self, from: Duration, pick: impl Fn(&Frame) -> Option<f32>) -> Option<Duration> {
        let mut frames = self.frames.iter().filter(|f| f.t >= from);
        let start = pick(frames.next()?);
        frames.find(|f| pick(f) != start).map(|f| f.t - from)
    }

    /// Cells left empty, except while both axes are mid-motion at once
    /// (rows Neovim just brought in vertically have nothing beside them for
    /// a sideways shift until it settles). Those are allowed only a sliver.
    fn total_gaps(&self) -> usize {
        let moving = |v: Option<f32>, aim: Option<f32>| match (v, aim) {
            (Some(v), Some(a)) => (v - a).abs() > 0.01,
            _ => false,
        };
        let mut total = 0;
        for f in &self.frames {
            if moving(f.top, f.aim.0) && moving(f.left, f.aim.1) {
                assert!(f.gaps <= 2, "{} empty cells at {:?}", f.gaps, f.t);
            } else {
                total += f.gaps;
            }
        }
        total
    }
}

fn lines(n: usize, len: impl Fn(usize) -> usize) -> Vec<String> {
    (0..n).map(|i| line_text(i, len(i))).collect()
}

fn long_lines() -> Vec<String> {
    lines(300, |_| 400)
}

/// Every third line short, every seventh empty.
fn mixed_lines() -> Vec<String> {
    lines(300, |i| match i {
        i if i % 7 == 0 => 0,
        i if i % 3 == 0 => 10,
        _ => 400,
    })
}

const LATENCIES: [u64; 3] = [0, 30, 80];

#[test]
fn vertical_swipes_with_momentum() {
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(long_lines(), ms(lat), "") else {
            return;
        };
        let mut input = swipe(ms(0), 30.0, 0.0, 200, true);
        input.extend(swipe(ms(1500), -12.0, 0.0, 150, true));
        sim.play(&input, ms(800));
        let name = format!("vertical, latency {lat}ms");
        sim.report(&name);
        sim.assert_no_jumps(&name);
        sim.assert_at_rest(&name);
        assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
    }
}

#[test]
fn sideways_swipes_with_momentum() {
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(long_lines(), ms(lat), "") else {
            return;
        };
        let mut input = swipe(ms(0), 0.0, 40.0, 200, true);
        input.extend(swipe(ms(1500), 0.0, -15.0, 150, true));
        sim.play(&input, ms(800));
        let name = format!("sideways, latency {lat}ms");
        sim.report(&name);
        assert!(
            sim.frames.iter().all(|f| f.top == Some(0.0)),
            "{name}: moved vertically"
        );
        sim.assert_no_jumps(&name);
        sim.assert_at_rest(&name);
        assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
    }
}

/// Sideways, then straight into a vertical swipe: vertical moves at once,
/// and the sideways position stays.
#[test]
fn vertical_right_after_sideways() {
    for lat in LATENCIES {
        for gap in [0u64, 40, 120, 400] {
            let Some(mut sim) = Sim::new(long_lines(), ms(lat), "") else {
                return;
            };
            let mut input = swipe(ms(0), 0.0, 25.0, 150, true);
            let v_start = input.last().unwrap().at + ms(gap);
            input.extend(swipe(v_start, 20.0, 0.0, 200, true));
            sim.play(&input, ms(800));
            let name = format!("sideways then vertical after {gap}ms, latency {lat}ms");
            sim.report(&name);
            sim.assert_no_jumps(&name);
            sim.assert_at_rest(&name);
            // Vertical follows the fingers as soon as Neovim can answer.
            let moved = sim.first_move(v_start, |f| f.top).expect("never moved");
            assert!(
                moved <= ms(lat) + ms(3 * 8),
                "{name}: vertical took {moved:?} to start"
            );
            // While vertical moves, sideways only finishes lining up.
            let lefts: Vec<f32> = sim
                .span(v_start + moved, v_start + ms(600))
                .filter_map(|f| f.left)
                .collect();
            let spread = lefts.iter().cloned().fold(f32::MIN, f32::max)
                - lefts.iter().cloned().fold(f32::MAX, f32::min);
            assert!(spread <= 1.0, "{name}: sideways drifted {spread}");
            assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
        }
    }
}

/// Vertical, then straight into a sideways swipe.
#[test]
fn sideways_right_after_vertical() {
    for lat in LATENCIES {
        for gap in [0u64, 40, 120] {
            let Some(mut sim) = Sim::new(long_lines(), ms(lat), "") else {
                return;
            };
            let mut input = swipe(ms(0), 20.0, 0.0, 150, true);
            let h_start = input.last().unwrap().at + ms(gap);
            input.extend(swipe(h_start, 0.0, 25.0, 200, true));
            sim.play(&input, ms(800));
            let name = format!("vertical then sideways after {gap}ms, latency {lat}ms");
            sim.report(&name);
            sim.assert_no_jumps(&name);
            sim.assert_at_rest(&name);
            let moved = sim.first_move(h_start, |f| f.left).expect("never moved");
            assert!(
                moved <= ms(lat) + ms(3 * 8),
                "{name}: sideways took {moved:?} to start"
            );
            assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
        }
    }
}

/// Short alternating swipes, each starting before the last has settled.
#[test]
fn alternating_axes_quickly() {
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(long_lines(), ms(lat), "") else {
            return;
        };
        let mut input = Vec::new();
        let mut t = ms(0);
        for i in 0..8 {
            let (r, c) = if i % 2 == 0 { (6.0, 0.0) } else { (0.0, 9.0) };
            let sign = if i % 4 < 2 { 1.0 } else { -0.5 };
            input.extend(swipe(t, r * sign, c * sign, 80, i % 3 == 0));
            t = input.last().unwrap().at + ms(30);
        }
        sim.play(&input, ms(800));
        let name = format!("alternating, latency {lat}ms");
        sim.report(&name);
        sim.assert_no_jumps(&name);
        sim.assert_at_rest(&name);
        assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
    }
}

/// Scrolled right, then down through short and empty lines: the view
/// stays where it is sideways.
#[test]
fn vertical_keeps_sideways_position_over_short_lines() {
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(mixed_lines(), ms(lat), "normal! 2G") else {
            return;
        };
        let mut input = swipe(ms(0), 0.0, 30.0, 150, false);
        input.extend(swipe(ms(800), 40.0, 0.0, 300, true));
        input.extend(swipe(ms(2500), -25.0, 0.0, 200, true));
        sim.play(&input, ms(800));
        let name = format!("short lines, latency {lat}ms");
        sim.report(&name);
        sim.assert_no_jumps(&name);
        sim.assert_at_rest(&name);
        assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
        let lefts: Vec<f32> = sim.span(ms(700), ms(4000)).filter_map(|f| f.left).collect();
        assert!(
            lefts.iter().all(|&l| l == lefts[0]),
            "{name}: sideways position changed: {lefts:?}"
        );
        assert!(lefts[0] >= 29.0, "{name}: didn't scroll right first");
    }
}

/// Pushing past every edge: nothing moves past it and nothing springs back.
#[test]
fn edges_hold() {
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(long_lines(), ms(lat), "") else {
            return;
        };
        let mut input = swipe(ms(0), -10.0, 0.0, 150, true); // up at the top
        input.extend(swipe(ms(600), 0.0, -10.0, 150, true)); // left at the left
        input.extend(swipe(ms(1200), 400.0, 0.0, 300, true)); // down past the end
        input.extend(swipe(ms(2500), 0.0, 500.0, 300, true)); // right past the end
        sim.play(&input, ms(800));
        let name = format!("edges, latency {lat}ms");
        sim.report(&name);
        sim.assert_no_jumps(&name);
        sim.assert_at_rest(&name);
        assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
        for f in &sim.frames {
            let (top, left) = (f.top.unwrap(), f.left.unwrap());
            assert!(
                (0.0..=299.0).contains(&top),
                "{name}: top {top} at {:?}",
                f.t
            );
            assert!(
                (0.0..=399.0).contains(&left),
                "{name}: left {left} at {:?}",
                f.t
            );
        }
        // Once at an edge, it doesn't go past and come back.
        let tops: Vec<f32> = sim.span(ms(0), ms(600)).filter_map(|f| f.top).collect();
        assert!(
            tops.iter().all(|&t| t == 0.0),
            "{name}: past the top: {tops:?}"
        );
        let lefts: Vec<f32> = sim.span(ms(600), ms(1200)).filter_map(|f| f.left).collect();
        assert!(
            lefts.iter().all(|&l| l == 0.0),
            "{name}: past the left: {lefts:?}"
        );
        assert_eq!(sim.neovim_view(), (299.0, 399.0), "{name}: ends");
    }
}

/// Changing direction mid-swipe, on both axes.
#[test]
fn reversing_mid_swipe() {
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(long_lines(), ms(lat), "normal! 100G") else {
            return;
        };
        let mut input = swipe(ms(0), 15.0, 0.0, 120, false);
        input.extend(
            swipe(ms(128), -30.0, 0.0, 200, true)
                .into_iter()
                .filter(|i| i.phase != Phase::Started),
        );
        input.extend(swipe(ms(1500), 0.0, 20.0, 120, false));
        input.extend(
            swipe(ms(1628), 0.0, -15.0, 200, true)
                .into_iter()
                .filter(|i| i.phase != Phase::Started),
        );
        sim.play(&input, ms(800));
        let name = format!("reversing, latency {lat}ms");
        sim.report(&name);
        sim.assert_no_jumps(&name);
        sim.assert_at_rest(&name);
        assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
    }
}

/// Wheel notches, both axes, mixed.
#[test]
fn wheel_notches() {
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(long_lines(), ms(lat), "") else {
            return;
        };
        let mut input = notches(ms(0), 6, Axis::Vertical);
        input.extend(notches(ms(200), 4, Axis::Horizontal));
        input.extend(notches(ms(320), -3, Axis::Vertical));
        input.extend(notches(ms(800), -2, Axis::Horizontal));
        input.extend(notches(ms(830), 2, Axis::Vertical));
        sim.play(&input, ms(800));
        let name = format!("wheel, latency {lat}ms");
        sim.report(&name);
        sim.assert_no_jumps(&name);
        sim.assert_at_rest(&name);
        assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
        // 6 - 3 + 2 notches of 3 rows; 4 - 2 of 6 columns.
        assert_eq!(sim.neovim_view(), (15.0, 12.0), "{name}: where it ended");
    }
}

/// A hard fling: far and fast.
#[test]
fn fast_fling() {
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(long_lines(), ms(lat), "") else {
            return;
        };
        let input = swipe(ms(0), 120.0, 0.0, 100, true);
        sim.play(&input, ms(800));
        let name = format!("fling, latency {lat}ms");
        sim.report(&name);
        sim.assert_no_jumps(&name);
        sim.assert_at_rest(&name);
        assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
    }
}

/// A fling down, interrupted by a sideways swipe while it's still sliding,
/// then a fling up interrupted the same way.
#[test]
fn sideways_interrupts_a_fling() {
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(long_lines(), ms(lat), "") else {
            return;
        };
        let mut input: Vec<Input> = swipe(ms(0), 40.0, 0.0, 100, true)
            .into_iter()
            .filter(|i| i.at < ms(250))
            .collect();
        input.extend(swipe(ms(250), 0.0, 20.0, 150, true));
        let mut up: Vec<Input> = swipe(ms(1200), -30.0, 0.0, 100, true)
            .into_iter()
            .filter(|i| i.at < ms(1400))
            .collect();
        input.append(&mut up);
        input.extend(swipe(ms(1400), 0.0, -12.0, 150, true));
        sim.play(&input, ms(800));
        let name = format!("fling interrupted, latency {lat}ms");
        sim.report(&name);
        sim.assert_no_jumps(&name);
        sim.assert_at_rest(&name);
        assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
    }
}

/// With 'scrolloff' set, as many configs do.
#[test]
fn with_scrolloff() {
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(mixed_lines(), ms(lat), "set scrolloff=5 | normal! 2G") else {
            return;
        };
        let mut input = swipe(ms(0), 0.0, 30.0, 150, false);
        input.extend(swipe(ms(600), 30.0, 0.0, 200, true));
        input.extend(swipe(ms(1800), 0.0, -10.0, 100, false));
        input.extend(swipe(ms(2300), -20.0, 0.0, 200, true));
        sim.play(&input, ms(800));
        let name = format!("scrolloff, latency {lat}ms");
        sim.report(&name);
        sim.assert_no_jumps(&name);
        sim.assert_at_rest(&name);
        assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
        let lefts: Vec<f32> = sim.span(ms(700), ms(1800)).filter_map(|f| f.left).collect();
        assert!(
            lefts.iter().all(|&l| l == lefts[0]),
            "{name}: sideways position changed: {lefts:?}"
        );
    }
}

/// Scrolled further right than any line in a stretch of short lines:
/// Neovim has to move sideways to keep the cursor in view. The vertical
/// scroll carries on smoothly, and the view slides left to the short lines
/// instead of jumping.
#[test]
fn past_every_line_in_view() {
    // 30 long lines, then 200 short ones.
    let lines = lines(300, |i| if i < 30 { 400 } else { 8 });
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(lines.clone(), ms(lat), "") else {
            return;
        };
        let mut input = swipe(ms(0), 0.0, 50.0, 150, false);
        input.extend(swipe(ms(600), 60.0, 0.0, 300, true));
        sim.play(&input, ms(800));
        let name = format!("past every line, latency {lat}ms");
        sim.report(&name);
        sim.assert_no_jumps(&name);
        sim.assert_at_rest(&name);
        assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
    }
}

/// Like [`past_every_line_in_view`], but the short lines are long enough to
/// show text partway: the slide to them is seen, over many frames.
#[test]
fn slides_to_shorter_lines() {
    // 30 long lines, then 200 of 40 columns. With 'sidescroll' 0, Neovim
    // puts the cursor mid-window when it moves sideways, so the text it
    // slides to is in view.
    let lines = lines(300, |i| if i < 30 { 400 } else { 40 });
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(lines.clone(), ms(lat), "set sidescroll=0") else {
            return;
        };
        let mut input = swipe(ms(0), 0.0, 60.0, 150, false);
        input.extend(swipe(ms(600), 60.0, 0.0, 300, true));
        sim.play(&input, ms(800));
        let name = format!("slides to shorter lines, latency {lat}ms");
        sim.report(&name);
        sim.assert_no_jumps(&name);
        sim.assert_at_rest(&name);
        assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
        let (_, left) = sim.neovim_view();
        assert!(
            left > 0.0 && left < 40.0,
            "{name}: Neovim ended at leftcol {left}"
        );
        let start = sim.frames.iter().filter_map(|f| f.left).fold(0.0, f32::max);
        // Seen sliding through the columns where the text is: a quarter of
        // a second or so, not a snap.
        let sliding = sim
            .frames
            .iter()
            .filter(|f| {
                f.left
                    .is_some_and(|l| l > left + 1.0 && l < 39.0 && l < start - 1.0)
            })
            .count();
        assert!(
            sliding >= 6,
            "{name}: seen sliding in only {sliding} frames"
        );
    }
}

/// Into the short lines with wheel notches, then straight back up while
/// the slide to them is still going, then sideways.
#[test]
fn back_and_sideways_during_the_slide() {
    let lines = lines(300, |i| if i < 30 { 400 } else { 40 });
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(lines.clone(), ms(lat), "set sidescroll=0") else {
            return;
        };
        let mut input = swipe(ms(0), 0.0, 60.0, 150, false);
        input.extend(notches(ms(600), 14, Axis::Vertical));
        input.extend(swipe(ms(1100), -30.0, 0.0, 200, false));
        input.extend(swipe(ms(1400), 0.0, 10.0, 120, false));
        sim.play(&input, ms(900));
        let name = format!("back and sideways during the slide, latency {lat}ms");
        sim.report(&name);
        sim.assert_no_jumps(&name);
        sim.assert_at_rest(&name);
        assert_eq!(sim.total_gaps(), 0, "{name}: gaps");
    }
}

/// Lines for the wrapped scenarios: each wraps to three screen rows.
const WRAP_LEN: usize = 150;
const WRAP_ROWS: usize = 3;

/// With 'smoothscroll', a wheel notch scrolls 3 screen rows, as Neovim's
/// own wheel does, though Neovim redraws the window rather than moving its
/// rows; the same notches back return to the start (#224).
#[test]
fn smoothscroll_notches_move_screen_rows() {
    for lat in LATENCIES {
        let Some(mut sim) = Sim::new(
            lines(300, |_| WRAP_LEN),
            ms(lat),
            "set wrap smoothscroll nonumber",
        ) else {
            return;
        };
        sim.wrapped = true;
        let name = format!("smoothscroll notches, latency {lat}ms");
        // Neovim's view after each notch: lines are 3 rows, a notch 3 rows.
        let steps = [
            (1, (2, 0)),
            (1, (3, 0)),
            (-1, (2, 0)),
            (-1, (1, 0)),
            (-1, (1, 0)),
        ];
        let mut slid = false;
        for (notch, want) in steps {
            let from = sim.frames.len();
            sim.play(&notches(ms(0), notch, Axis::Vertical), ms(500));
            sim.report(&name);
            assert_eq!(sim.neovim_skipcol(), want, "{name}: after {notch}");
            let s = &sim.ui.scroll[&sim.grid];
            assert!(s.vertical_idle(), "{name}: still moving");
            let rows = ((want.0 - 1) as usize * WRAP_ROWS) as f32;
            assert_eq!(sim.frames.last().unwrap().top, Some(rows), "{name}: drawn");
            // It slides there, a little each frame, without gaps.
            let mut last = sim.frames[from.saturating_sub(1)].top;
            for f in &sim.frames[from..] {
                if let (Some(a), Some(b)) = (last, f.top) {
                    assert!(
                        (b - a).abs() < 1.0,
                        "{name}: jumped {a} -> {b} at {:?}",
                        f.t
                    );
                    slid |= b.fract() != 0.0;
                }
                assert_eq!(f.gaps, 0, "{name}: gaps at {:?}", f.t);
                last = f.top.or(last);
            }
        }
        assert!(slid, "{name}: no slide");
    }
}
