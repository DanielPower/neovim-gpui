//! Plugins' notifications (`gui.notify`): raised cards at the bottom right
//! of the editor, with a severity icon, the text, and buttons. Neovim's own
//! messages stack above them (see `Layout::messages_inset`).

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Entity, FontWeight, Pixels, SharedString, canvas, div, prelude::*, px,
};
use gui_model::protocol::{Notice, spans_text};
use rmpv::Value;

use crate::elements::{icon_sized, popover_shadow, styled};
use crate::host::Host;

/// Space between the cards and the editor's right edge, as for messages.
const MARGIN: Pixels = px(12.);
pub(crate) const WIDTH: Pixels = px(380.);

/// The cards, or `None` when there are none. `inset` gets the height they
/// take, so the editor can draw Neovim's messages above them. `bottom` is
/// how far up from the editor's bottom they start: above the statusline
/// under the windows when there's one (see `Editor::notices_bottom`).
pub fn overlay(
    host: &Entity<Host>,
    inset: Rc<Cell<Pixels>>,
    bottom: Pixels,
    cx: &App,
) -> Option<AnyElement> {
    let h = host.read(cx);
    if h.notices.is_empty() {
        if inset.get() != px(0.) {
            inset.set(px(0.));
        }
        return None;
    }
    let cards: Vec<AnyElement> = h.notices.iter().map(|n| card(host, n, cx)).collect();
    Some(
        div()
            .absolute()
            .right(MARGIN)
            .bottom(bottom)
            .w(WIDTH)
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(cards)
            // Measure the stack for the messages above it.
            .child(
                canvas(
                    move |bounds, window, _| {
                        let height = bounds.size.height + px(8.);
                        if inset.get() != height {
                            inset.set(height);
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .into_any_element(),
    )
}

fn card(host_entity: &Entity<Host>, n: &Notice, cx: &App) -> AnyElement {
    let host = host_entity.read(cx);
    let chrome = host.chrome;
    let ui = host.ui;
    // vim.log.levels: ERROR 4, WARN 3, INFO 2.
    let severity = match n.level {
        l if l >= 4 => Some(("circle-x", chrome.error)),
        3 => Some(("triangle-alert", chrome.warn)),
        _ => None,
    };
    let id = n.id;
    let close = {
        let host = host_entity.clone();
        div()
            .id(SharedString::from(format!("notice-{id}-close")))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(20.))
            .rounded(crate::theme::RADIUS_SM)
            .cursor_pointer()
            .hover(move |s| s.bg(chrome.hover_bg))
            .tooltip(crate::elements::tooltip("Close".into(), chrome))
            .child(icon_sized(host_entity.read(cx), "x", px(14.), chrome.muted))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                host.update(cx, |h, cx| h.close_notice(id, cx));
            })
    };
    let mut buttons = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .justify_end()
        .gap(px(6.));
    for (i, action) in n.actions.iter().enumerate() {
        // The first action is the one the user most likely wants.
        let primary = i == 0;
        let handler = action.on_click;
        let host = host_entity.clone();
        let label = spans_text(&action.label);
        let mut b = div()
            .id(SharedString::from(format!("notice-{id}-{i}")))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .h(ui.row)
            .px(px(10.))
            .rounded(crate::theme::RADIUS_SM)
            .border_1()
            .when(primary, |b| {
                b.bg(chrome.accent)
                    .border_color(chrome.accent)
                    .text_color(chrome.on_accent)
            })
            .when(!primary, |b| {
                b.bg(chrome.raised_bg)
                    .border_color(chrome.border_strong)
                    .text_color(chrome.panel_fg)
            })
            .when_some(action.icon.as_deref(), |b, g| {
                let fg = if primary {
                    chrome.on_accent
                } else {
                    chrome.panel_fg
                };
                b.child(icon_sized(host_entity.read(cx), g, ui.icon, fg))
            })
            .child(label);
        if action.disabled {
            b = b.opacity(0.45);
        } else {
            b = b
                .cursor_pointer()
                .hover(move |s| {
                    if primary {
                        s.opacity(0.88)
                    } else {
                        s.bg(chrome.hover_bg)
                    }
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    host.update(cx, |h, cx| {
                        if let Some(handler) = handler {
                            let args = Value::Map(vec![("id".into(), id.into())]);
                            h.fire(handler, args, cx);
                        }
                        h.close_notice(id, cx);
                    });
                });
        }
        buttons = buttons.child(b);
    }
    div()
        .id(SharedString::from(format!("notice-{id}")))
        .occlude()
        .flex()
        .flex_col()
        .gap(px(8.))
        .px(px(12.))
        .py(px(10.))
        .rounded(crate::theme::RADIUS_POPOVER)
        .bg(chrome.raised_bg)
        .border_1()
        .border_color(chrome.border_strong)
        .shadow(popover_shadow(chrome))
        .text_color(chrome.panel_fg)
        .when_some(host.font.clone(), |d, f| d.font(f))
        .text_size(ui.text)
        .child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(8.))
                .when_some(severity, |d, (glyph, color)| {
                    d.child(
                        div()
                            .pt(px(1.))
                            .child(icon_sized(host, glyph, ui.icon, color)),
                    )
                })
                .child(div().flex_1().min_w_0().child(styled(
                    host,
                    &[gui_model::protocol::Span::plain(n.text.clone())],
                )))
                .child(close),
        )
        .when(!n.actions.is_empty(), |d| d.child(buttons))
        .when(n.actions.is_empty(), |d| d.font_weight(FontWeight::NORMAL))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gpui::{
        AppContext as _, Context, Entity, IntoElement, Modifiers, MouseButton, Pixels, Render,
        TestAppContext, WeakEntity, Window, div, point, prelude::*, px,
    };
    use gui_model::protocol::Notice;

    use crate::host::Host;

    const EDITOR_WIDTH: Pixels = px(600.);
    const EDITOR_HEIGHT: Pixels = px(400.);

    /// Stands in for the workspace's editor area: the cards over it,
    /// `bottom` up from its bottom, noting the clicks that reach it.
    struct Root {
        host: Entity<Host>,
        bottom: Pixels,
        inset: Rc<Cell<Pixels>>,
        clicks: Rc<RefCell<Vec<gpui::Point<Pixels>>>>,
    }

    impl Render for Root {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.clicks.clone();
            div()
                .relative()
                .w(EDITOR_WIDTH)
                .h(EDITOR_HEIGHT)
                .on_mouse_down(MouseButton::Left, move |e, _, _| {
                    clicks.borrow_mut().push(e.position)
                })
                .children(super::overlay(
                    &self.host,
                    self.inset.clone(),
                    self.bottom,
                    cx,
                ))
        }
    }

    /// Whether a click at `y`, in the middle of the cards' column, reaches
    /// the editor under them rather than a card.
    fn reaches_the_editor(
        cx: &mut gpui::VisualTestContext,
        clicks: &Rc<RefCell<Vec<gpui::Point<Pixels>>>>,
        y: Pixels,
    ) -> bool {
        let x = EDITOR_WIDTH - super::MARGIN - super::WIDTH / 2.;
        let before = clicks.borrow().len();
        cx.simulate_click(point(x, y), Modifiers::default());
        clicks.borrow().len() > before
    }

    /// #235: the cards start `bottom` up from the editor's bottom (above
    /// the statusline under the windows, as `Editor::notices_bottom` works
    /// it out), not `MARGIN` up over the statusline.
    #[gpui::test]
    fn the_cards_start_bottom_up_from_the_editor_bottom(cx: &mut TestAppContext) {
        let host = cx.new(|_| {
            let chrome = crate::theme::Chrome::from_ui(&nvim_ui::ui::UiState::new());
            Host::with_layout_file(WeakEntity::new_invalid(), chrome, None)
        });
        host.update(cx, |h, _| {
            h.notices.push(Notice {
                id: 1,
                text: "Saved".into(),
                level: 2,
                actions: Vec::new(),
                timeout: None,
            })
        });
        for bottom in [super::MARGIN, px(100.)] {
            let clicks = Rc::new(RefCell::new(Vec::new()));
            let inset = Rc::new(Cell::new(px(0.)));
            let (_, cx) = cx.add_window_view({
                let (host, clicks, inset) = (host.clone(), clicks.clone(), inset.clone());
                move |_, _| Root {
                    host,
                    bottom,
                    inset,
                    clicks,
                }
            });
            cx.run_until_parked();
            let card = inset.get() - px(8.);
            assert!(card > px(8.), "{bottom:?}: no card drawn ({card:?})");
            let edge = EDITOR_HEIGHT - bottom;
            assert!(
                !reaches_the_editor(cx, &clicks, edge - px(2.)),
                "{bottom:?}: no card just above {edge:?}"
            );
            assert!(
                !reaches_the_editor(cx, &clicks, edge - card + px(2.)),
                "{bottom:?}: no card at its top"
            );
            assert!(
                reaches_the_editor(cx, &clicks, edge + px(2.)),
                "{bottom:?}: a card below {edge:?}"
            );
            assert!(
                reaches_the_editor(cx, &clicks, edge - card - px(2.)),
                "{bottom:?}: a card above its top"
            );
        }
    }
}
