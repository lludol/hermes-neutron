//! What all cards share: buttons that fit into a narrow tile, and content that scrolls in a low one.

use super::card;
use gpui::{
    AnyElement, App, Div, ElementId, Hsla, Rems, ScrollHandle, SharedString, Window, div, prelude::*, rems,
};
use gpui_kit::component::{
    Sizable,
    button::Button,
    scroll::{Scrollbar, ScrollbarMode},
};

/// A card whose content scrolls gets no lower than this.
const LOW_CARD: Rems = rems(6.);

/// What scrolls inside of a card gets no lower than this, or nobody would see that there is more.
pub const FEW_LINES: Rems = rems(4.5);

/// Labels of buttons with more letters may not fit into a card of the narrowest tile.
const SHORT_LABEL: usize = 14;

/// Whether a text scrolls by itself in a card. A shorter one is there whole, and has no empty space below it.
pub fn is_long(text: &str) -> bool {
    text.lines().count() > 2 || text.chars().count() > 250
}

/// The place for the buttons of a card. Those that don't fit go on another line.
pub fn card_buttons() -> Div {
    div().flex_none().flex().flex_wrap().items_center().gap_2()
}

/// A button of a card. In a narrow tile, a long label is cut off, and whole in the tooltip.
pub fn card_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    let label = label.into();
    let may_not_fit = label.chars().count() > SHORT_LABEL;
    let button = Button::new(id).small().max_w_full().label(label.clone());
    button.when(may_not_fit, |button| button.tooltip(label))
}

/// Something that scrolls if it is high, or if there is little space.
pub fn scroll_area(id: SharedString, content: impl IntoElement, window: &mut Window, cx: &mut App) -> Div {
    scroll_box(id, div().child(div().pr_3().child(content)), 0., window, cx).min_h(FEW_LINES).max_h(rems(20.))
}

/// Lets `area` scroll if there is less space than it needs. The bar is always there then, so that nobody agrees to
/// what is below without knowing of it. It stands `right` rems from the edge.
fn scroll_box(id: SharedString, area: Div, right: f32, window: &mut Window, cx: &mut App) -> Div {
    let handle = window.use_keyed_state(id.clone(), cx, |_, _| ScrollHandle::new()).read(cx).clone();
    let bar = Scrollbar::vertical(&handle).id((ElementId::from(id.clone()), "bar"));
    // The bar is drawn over the area, so that is wider than what is in it.
    let area = area.id(id).mr(rems(right)).pr(rems(-right));
    let area = area.min_h_0().overflow_y_scroll().track_scroll(&handle);
    let bar = div().absolute().inset_0().child(bar.mode(ScrollbarMode::Always));
    div().relative().min_h_0().flex().flex_col().child(area).child(bar)
}

/// A card for a low tile. What scrolls in `content` gives way first, and then all of it scrolls.
pub fn low_card(id: SharedString, color: Hsla, content: Div, window: &mut Window, cx: &mut App) -> Div {
    let content = scroll_box(id, content.flex().flex_col().gap_3(), -0.75, window, cx);
    card(color).min_h(LOW_CARD).flex().flex_col().child(content)
}

/// The cards above a message box. If all of them are higher than the tile, they scroll, and the message box stays.
pub fn card_area(id: &'static str, cards: Vec<AnyElement>, window: &mut Window, cx: &mut App) -> Option<Div> {
    let area = div().flex().flex_col().gap_2();
    (!cards.is_empty()).then(|| scroll_box(id.into(), area.children(cards), -1., window, cx))
}

#[cfg(test)]
mod tests {
    use super::is_long;

    #[test]
    fn only_long_text_gives_way() {
        assert!(!is_long("") && !is_long("One line\nand another"));
        assert!(is_long("1\n2\n3") && is_long(&"word ".repeat(60)));
    }
}
