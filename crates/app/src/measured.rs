//! A list whose rows differ in height (some wrap): GPUI's measuring
//! `list`, kept in step with its model so only the rows that changed are
//! measured again.
//!
//! Every row is measured, not only the visible ones, so scrolling to a row
//! far away lands on it (an unmeasured row would count as one line). That
//! costs about 20 µs a row, so a model change mustn't measure them all
//! again: a change to `current` measures nothing, and a refresh measures
//! the rows that came in or changed size.

use std::collections::HashMap;
use std::ops::Range;

use gpui::{Font, ListAlignment, ListOffset, ListState, Pixels, SharedString, px};
use gui_model::model::TreeModel;

use crate::theme::UiMetrics;

/// What sets a row's size besides its item: the sizes and fonts rows are
/// drawn in. When it changes (a zoom, another font), every row is measured
/// again.
#[derive(Clone, PartialEq)]
pub struct Look {
    pub ui: UiMetrics,
    pub font: Option<Font>,
    pub mono: Option<Font>,
    pub mono_size: Pixels,
    pub icon_family: Option<SharedString>,
}

/// A row as it was measured: its key, depth and layout stamp.
#[derive(Clone, PartialEq)]
struct Measured {
    key: String,
    depth: usize,
    stamp: u64,
}

pub struct MeasuredList {
    pub state: ListState,
    /// The model's `layout_version` the rows were last brought up to.
    layout: u64,
    look: Look,
    rows: Vec<Measured>,
}

fn measured_rows(m: &TreeModel) -> Vec<Measured> {
    m.visible_rows()
        .iter()
        .map(|r| Measured {
            key: r.key.clone(),
            depth: r.depth,
            stamp: m.layout_stamp(&r.key),
        })
        .collect()
}

impl MeasuredList {
    pub fn new(m: &TreeModel, look: Look) -> Self {
        let rows = measured_rows(m);
        MeasuredList {
            state: ListState::new(rows.len(), ListAlignment::Top, px(200.))
                .with_uniform_item_height(look.ui.row)
                .measure_all(),
            layout: m.layout_version,
            look,
            rows,
        }
    }

    /// Bring the list up to date with its model. Rows that are still there
    /// and the same size keep their heights; the rest are measured on the
    /// next frame. The row at the top stays at the top, by key, so rows
    /// coming and going above it don't move the view.
    pub fn sync(&mut self, m: &TreeModel, look: &Look) {
        if self.look != *look {
            self.look = look.clone();
            self.state.remeasure_items(0..self.rows.len());
        }
        if self.layout == m.layout_version {
            return;
        }
        self.layout = m.layout_version;
        let rows = measured_rows(m);
        let same_keys = self.rows.len() == rows.len()
            && self.rows.iter().zip(&rows).all(|(a, b)| a.key == b.key);
        if same_keys {
            let changed = (0..rows.len()).filter(|&i| self.rows[i] != rows[i]);
            for range in runs(changed) {
                self.state.remeasure_items(range);
            }
            self.rows = rows;
            return;
        }

        let top = self.state.logical_scroll_top();
        let diff = diff(&self.rows, &rows);
        // Where the row at the top went or, if it's gone, the next row
        // after it that's still here.
        let new_at: HashMap<&str, usize> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.key.as_str(), i))
            .collect();
        let top_row = self
            .rows
            .get(top.item_ix)
            .map(|r| new_at.get(r.key.as_str()));
        let want = match top_row {
            Some(Some(&item_ix)) => ListOffset {
                item_ix,
                offset_in_item: top.offset_in_item,
            },
            _ => ListOffset {
                item_ix: self
                    .rows
                    .iter()
                    .skip(top.item_ix)
                    .find_map(|r| new_at.get(r.key.as_str()).copied())
                    .unwrap_or(rows.len()),
                offset_in_item: px(0.),
            },
        };
        // From the end, so each hunk's place is still as it was.
        for hunk in diff.hunks.iter().rev() {
            self.state.splice(hunk.old.clone(), hunk.new.len());
        }
        for range in runs(diff.resized) {
            self.state.remeasure_items(range);
        }
        // Splicing doesn't ask a measure-everything list to measure again
        // (only the visible rows would be): marking no rows for measuring
        // does, and it measures only the ones not measured yet.
        self.state.remeasure_items(0..0);

        if self.state.logical_scroll_top() != want {
            self.state.scroll_to(want);
        }
        self.rows = rows;
    }
}

/// Consecutive indices, as ranges.
fn runs(ixs: impl IntoIterator<Item = usize>) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for ix in ixs {
        match out.last_mut() {
            Some(r) if r.end == ix => r.end += 1,
            _ => out.push(ix..ix + 1),
        }
    }
    out
}

/// Old rows `old` replaced by new rows `new` (indices into each list).
#[derive(Debug, PartialEq)]
struct Hunk {
    old: Range<usize>,
    new: Range<usize>,
}

#[derive(Debug, PartialEq)]
struct Diff {
    /// In order.
    hunks: Vec<Hunk>,
    /// Rows kept (by key) that changed size or depth, by new index.
    resized: Vec<usize>,
}

/// How to turn `old` into `new`, keeping as many rows as it can: the
/// longest run of keys found in both in the same order. Keys are unique.
fn diff(old: &[Measured], new: &[Measured]) -> Diff {
    let at: HashMap<&str, usize> = old
        .iter()
        .enumerate()
        .map(|(i, r)| (r.key.as_str(), i))
        .collect();
    // (new index, old index) of the rows in both.
    let both: Vec<(usize, usize)> = new
        .iter()
        .enumerate()
        .filter_map(|(j, r)| Some((j, *at.get(r.key.as_str())?)))
        .collect();
    let kept = longest_increasing(&both);

    let mut hunks = Vec::new();
    let mut resized = Vec::new();
    let (mut i, mut j) = (0, 0);
    for &(nj, oi) in &kept {
        if oi > i || nj > j {
            hunks.push(Hunk {
                old: i..oi,
                new: j..nj,
            });
        }
        if old[oi] != new[nj] {
            resized.push(nj);
        }
        i = oi + 1;
        j = nj + 1;
    }
    if i < old.len() || j < new.len() {
        hunks.push(Hunk {
            old: i..old.len(),
            new: j..new.len(),
        });
    }
    Diff { hunks, resized }
}

/// The longest subsequence of `pairs` (in order of their first index)
/// whose second index increases. O(n log n).
fn longest_increasing(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    // tails[k]: the index in `pairs` of the smallest tail of a run of k+1.
    let mut tails: Vec<usize> = Vec::new();
    let mut prev: Vec<Option<usize>> = vec![None; pairs.len()];
    for (p, &(_, v)) in pairs.iter().enumerate() {
        let k = tails.partition_point(|&t| pairs[t].1 < v);
        if k > 0 {
            prev[p] = Some(tails[k - 1]);
        }
        if k == tails.len() {
            tails.push(p);
        } else {
            tails[k] = p;
        }
    }
    let mut out = Vec::with_capacity(tails.len());
    let mut at = tails.last().copied();
    while let Some(p) = at {
        out.push(pairs[p]);
        at = prev[p];
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gpui::{
        AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, VisualTestContext, Window, div, list, point, size,
    };
    use gui_model::model::{Change, Item};
    use gui_model::protocol::Span;

    use super::*;

    /// A row's height: 10px for each character of its text, so a change of
    /// text is a change of height.
    fn height(m: &TreeModel, key: &str) -> f32 {
        let text = &m.item(key).unwrap().text[0].text;
        10. * text.len() as f32
    }

    fn item(key: &str, text: &str) -> Item {
        Item {
            key: key.into(),
            text: vec![Span::plain(text)],
            wrap: true,
            ..Default::default()
        }
    }

    fn look(text: f32) -> Look {
        Look {
            ui: UiMetrics::new(text, false),
            font: None,
            mono: None,
            mono_size: px(13.),
            icon_family: None,
        }
    }

    /// `n` rows, `r0`.., of 1 to 3 characters.
    fn items(n: usize) -> Vec<Item> {
        (0..n)
            .map(|i| item(&format!("r{i}"), &"x".repeat(1 + i % 3)))
            .collect()
    }

    struct View {
        model: Rc<RefCell<TreeModel>>,
        list: Rc<RefCell<MeasuredList>>,
        look: Rc<RefCell<Look>>,
        renders: Rc<Cell<usize>>,
    }

    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (model, renders) = (self.model.clone(), self.renders.clone());
            self.list
                .borrow_mut()
                .sync(&self.model.borrow(), &self.look.borrow());
            let state = self.list.borrow().state.clone();
            list(state, move |ix, _, _| {
                renders.set(renders.get() + 1);
                let m = model.borrow();
                let key = &m.visible_rows()[ix].key;
                div()
                    .w_full()
                    .h(px(height(&m, key)))
                    .child(key.clone())
                    .into_any_element()
            })
            .w_full()
            .h_full()
        }
    }

    const VIEW: f32 = 100.;

    struct Fixture {
        cx: VisualTestContext,
        view: gpui::Entity<View>,
        model: Rc<RefCell<TreeModel>>,
        list: Rc<RefCell<MeasuredList>>,
        look: Rc<RefCell<Look>>,
        renders: Rc<Cell<usize>>,
    }

    impl Fixture {
        fn new(cx: &mut TestAppContext, items: Vec<Item>) -> Self {
            let mut cx = cx.add_empty_window().clone();
            let model = Rc::new(RefCell::new(TreeModel::new()));
            model.borrow_mut().apply(Change::Set(items));
            model.borrow_mut().rows();
            let look = Rc::new(RefCell::new(look(13.)));
            let list = Rc::new(RefCell::new(MeasuredList::new(
                &model.borrow(),
                look.borrow().clone(),
            )));
            let renders = Rc::new(Cell::new(0));
            let view = cx.update(|_, cx| {
                cx.new(|_| View {
                    model: model.clone(),
                    list: list.clone(),
                    look: look.clone(),
                    renders: renders.clone(),
                })
            });
            let mut f = Fixture {
                cx,
                view,
                model,
                list,
                look,
                renders,
            };
            f.frame();
            f
        }

        fn apply(&mut self, change: Change) {
            let mut m = self.model.borrow_mut();
            m.apply(change);
            m.rows();
        }

        /// Draw a frame; the number of rows it rendered.
        fn frame(&mut self) -> usize {
            self.renders.set(0);
            let view = self.view.clone();
            self.cx
                .draw(point(px(0.), px(0.)), size(px(360.), px(VIEW)), |_, _| {
                    view.into_any_element()
                });
            self.renders.get()
        }

        /// The rows a frame renders with nothing to measure: the visible
        /// ones and the overdraw.
        fn ordinary(&mut self) -> usize {
            self.frame();
            self.frame()
        }

        /// The list's height, and the height its rows should add up to.
        fn heights(&self) -> (f32, f32) {
            let m = self.model.borrow();
            let want = m.visible_rows().iter().map(|r| height(&m, &r.key)).sum();
            let state = &self.list.borrow().state;
            let got = f32::from(state.max_offset_for_scrollbar().y) + VIEW;
            (got, want)
        }

        fn top_key(&self) -> String {
            let ix = self.list.borrow().state.logical_scroll_top().item_ix;
            self.model.borrow().visible_rows()[ix].key.clone()
        }
    }

    #[gpui::test]
    fn the_current_item_measures_nothing(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, items(300));
        let ordinary = f.ordinary();
        f.apply(Change::Current {
            key: Some("r150".into()),
            scroll: false,
        });
        assert_eq!(f.frame(), ordinary);
        let (got, want) = f.heights();
        assert_eq!(got, want);
    }

    #[gpui::test]
    fn a_partial_change_measures_only_the_changed_rows(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, items(300));
        let ordinary = f.ordinary();
        // Three rows well below the view change height; the rest are the
        // same, given again.
        let mut next = items(300);
        for i in [100, 101, 250] {
            next[i] = item(&format!("r{i}"), "xxxxxxx");
        }
        f.apply(Change::Set(next));
        assert_eq!(f.frame(), ordinary + 3);
        let (got, want) = f.heights();
        assert_eq!(got, want);
    }

    #[gpui::test]
    fn a_splice_keeps_the_other_rows_heights(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, items(300));
        f.list.borrow().state.scroll_to(ListOffset {
            item_ix: 50,
            offset_in_item: px(0.),
        });
        let ordinary = f.ordinary();
        assert_eq!(f.top_key(), "r50");
        // Rows go above the view and below it, and new ones come in both
        // places; one row moves.
        let mut next = items(300);
        next.drain(10..20);
        next.insert(5, item("new1", "xxxxx"));
        next.insert(6, item("new2", "xxxx"));
        next.drain(200..210);
        next.insert(220, item("new3", "xxxxxx"));
        let moved = next.remove(250);
        next.insert(150, moved);
        f.apply(Change::Set(next));
        // The new rows and the moved one.
        assert_eq!(f.frame(), ordinary + 4);
        assert_eq!(f.top_key(), "r50");
        let (got, want) = f.heights();
        assert_eq!(got, want);
    }

    #[gpui::test]
    fn the_top_row_gone_the_next_one_left_is_at_the_top(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, items(300));
        f.list.borrow().state.scroll_to(ListOffset {
            item_ix: 50,
            offset_in_item: px(0.),
        });
        f.ordinary();
        let mut next = items(300);
        next.drain(45..53);
        next.insert(0, item("new", "xx"));
        f.apply(Change::Set(next));
        f.frame();
        assert_eq!(f.top_key(), "r53");
    }

    #[gpui::test]
    fn a_full_reset_measures_every_row(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, items(300));
        f.ordinary();
        let next: Vec<Item> = (0..200)
            .map(|i| item(&format!("n{i}"), &"x".repeat(1 + i % 5)))
            .collect();
        f.apply(Change::Set(next));
        assert!(f.frame() >= 200);
        let (got, want) = f.heights();
        assert_eq!(got, want);
        // And once measured, an ordinary frame again.
        f.ordinary();
        let (got, want) = f.heights();
        assert_eq!(got, want);
    }

    #[gpui::test]
    fn a_new_look_measures_every_row(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, items(300));
        let ordinary = f.ordinary();
        *f.look.borrow_mut() = look(16.);
        assert_eq!(f.frame(), 300 + ordinary);
        assert_eq!(f.ordinary(), ordinary);
    }

    fn rows(keys: &str) -> Vec<Measured> {
        keys.chars()
            .map(|c| Measured {
                key: c.to_string(),
                depth: 0,
                stamp: 0,
            })
            .collect()
    }

    #[test]
    fn diffs_keep_the_longest_common_run() {
        let d = diff(&rows("abcdef"), &rows("abxdeg"));
        assert_eq!(
            d.hunks,
            [
                Hunk {
                    old: 2..3,
                    new: 2..3
                },
                Hunk {
                    old: 5..6,
                    new: 5..6
                },
            ]
        );
        // A row moved from the end to the front: one row out, one in.
        let d = diff(&rows("abcde"), &rows("eabcd"));
        assert_eq!(
            d.hunks,
            [
                Hunk {
                    old: 0..0,
                    new: 0..1
                },
                Hunk {
                    old: 4..5,
                    new: 5..5
                },
            ]
        );
        // Nothing in common.
        let d = diff(&rows("abc"), &rows("xy"));
        assert_eq!(
            d.hunks,
            [Hunk {
                old: 0..3,
                new: 0..2
            }]
        );
        // A row kept that changed size.
        let mut new = rows("abc");
        new[1].stamp = 7;
        let d = diff(&rows("xabc"), &new);
        assert_eq!(d.resized, [1]);
    }

    /// How long a frame takes after each kind of change, with rows shaped
    /// like the Problems panel's and real text shaping. Run with
    /// `cargo test --release -p neovim-gpui bench_problems -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_problems() {
        use gpui::prelude::FluentBuilder as _;
        use gpui::{
            FontWeight, HeadlessAppContext, HighlightStyle, InteractiveElement as _, StyledText,
            hsla,
        };
        use std::time::{Duration, Instant};

        /// A Problems row's item: the message wraps, the badge is a position.
        fn problem(key: &str, i: usize, line: usize) -> Item {
            let words = [
                "mismatched",
                "types",
                "expected",
                "`usize`",
                "found",
                "`&str`",
                "this",
                "value",
                "is",
                "never",
                "read",
                "consider",
                "borrowing",
                "here",
            ];
            let n = 6 + (i * 7) % 30;
            let msg: Vec<&str> = (0..n).map(|w| words[(i + w * 3) % words.len()]).collect();
            Item {
                key: key.into(),
                text: vec![Span::plain(msg.join(" "))],
                badge: vec![Span::plain(format!("{}:{}", line, 1 + i % 40))],
                icon: Some("error".into()),
                wrap: true,
                ..Default::default()
            }
        }

        struct Bench {
            model: Rc<RefCell<TreeModel>>,
            list: MeasuredList,
        }

        impl Render for Bench {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let model = self.model.clone();
                self.list.sync(&model.borrow(), &look(13.));
                list(self.list.state.clone(), move |ix, _, _| {
                    let m = model.borrow();
                    let row = &m.visible_rows()[ix];
                    let item = m.item(&row.key).unwrap();
                    let text = item.text[0].text.clone();
                    // The message's last word highlighted, as a source is.
                    let tail = text.rfind(' ').map_or(0, |i| i + 1)..text.len();
                    let current = m.current.as_deref() == Some(row.key.as_str());
                    div()
                        .id(ix)
                        .flex()
                        .flex_row()
                        .items_start()
                        .w_full()
                        .gap(px(6.))
                        .pl(px(8. + 12. * row.depth as f32))
                        .pr(px(8.))
                        .py(px(3.))
                        .when(current, |d| d.bg(hsla(0.6, 0.5, 0.5, 0.2)))
                        .child(div().flex_none().w(px(14.)).child("●"))
                        .child(div().flex_1().min_w_0().child(
                            StyledText::new(text).with_highlights([(
                                tail,
                                HighlightStyle {
                                    color: Some(hsla(0., 0., 0.5, 1.)),
                                    ..Default::default()
                                },
                            )]),
                        ))
                        .child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::MEDIUM)
                                .child(item.badge[0].text.clone()),
                        )
                        .into_any_element()
                })
                .w_full()
                .h_full()
                .font_family(crate::theme::UI_FAMILY)
                .text_size(px(13.))
            }
        }

        let text_system = gpui_platform::current_platform(true).text_system();
        for n in [1_000usize, 10_000] {
            let mut cx = HeadlessAppContext::new(text_system.clone());
            cx.update(|cx| {
                cx.text_system()
                    .add_fonts(
                        crate::theme::BUNDLED_UI_FONTS
                            .iter()
                            .map(|f| std::borrow::Cow::Borrowed(*f))
                            .collect(),
                    )
                    .unwrap()
            });
            let base: Vec<Item> = (0..n)
                .map(|i| problem(&format!("d{i}"), i, i + 1))
                .collect();
            // 1% of the problems are new (their message, so their key, changed).
            let some_new: Vec<Item> = base
                .iter()
                .enumerate()
                .map(|(i, it)| {
                    if i % 100 == 50 {
                        problem(&format!("e{i}"), i + 1, i + 1)
                    } else {
                        it.clone()
                    }
                })
                .collect();
            // 1% moved a line (same key, a new position in the badge).
            let some_moved: Vec<Item> = base
                .iter()
                .enumerate()
                .map(|(i, it)| {
                    if i % 100 == 50 {
                        problem(&it.key, i, i + 1000)
                    } else {
                        it.clone()
                    }
                })
                .collect();
            let all_new: Vec<Item> = (0..n)
                .map(|i| problem(&format!("f{i}"), i + 3, i + 1))
                .collect();

            let model = Rc::new(RefCell::new(TreeModel::new()));
            model.borrow_mut().apply(Change::Set(base.clone()));
            model.borrow_mut().rows();
            let window = cx
                .open_window(size(px(360.), px(400.)), |_, cx| {
                    cx.new(|_| Bench {
                        list: MeasuredList::new(&model.borrow(), look(13.)),
                        model: model.clone(),
                    })
                })
                .unwrap();
            let view = window.root(&mut cx).unwrap();
            let frame = |cx: &mut HeadlessAppContext| -> Duration {
                let start = Instant::now();
                cx.update(|cx| view.update(cx, |_, cx| cx.notify()));
                cx.update_window(window.into(), |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
                start.elapsed()
            };
            let apply = |change: Change| {
                let mut m = model.borrow_mut();
                m.apply(change);
                m.rows();
            };
            for _ in 0..3 {
                frame(&mut cx);
            }
            let reps = if n > 1_000 { 5 } else { 15 };
            let median = |mut v: Vec<Duration>| {
                v.sort();
                v[v.len() / 2]
            };
            let run = |name: &str,
                       cx: &mut HeadlessAppContext,
                       change: &dyn Fn(usize) -> Option<Change>| {
                let times: Vec<Duration> = (0..reps)
                    .map(|r| {
                        if let Some(c) = change(r) {
                            apply(c);
                        }
                        let t = frame(cx);
                        // Settle, and go back to the base for the next round.
                        frame(cx);
                        t
                    })
                    .collect();
                println!("{n:>6} rows  {name:<24} {:>9.2?}", median(times));
            };
            run("ordinary frame", &mut cx, &|_| None);
            run("set_current", &mut cx, &|r| {
                Some(Change::Current {
                    key: Some(format!("d{}", 100 + r)),
                    scroll: false,
                })
            });
            let alt = |a: &Vec<Item>, r: usize| {
                Some(Change::Set(if r.is_multiple_of(2) {
                    a.clone()
                } else {
                    base.clone()
                }))
            };
            run("1% new (splice)", &mut cx, &|r| alt(&some_new, r));
            run("1% moved (same keys)", &mut cx, &|r| alt(&some_moved, r));
            run("all new (reset)", &mut cx, &|r| alt(&all_new, r));
        }
    }
}
