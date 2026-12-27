//! What all cards share: buttons that fit into a narrow tile, and content that scrolls in a low one.

use super::{
    card,
    guard::{Look, Part, guard},
};
use crate::transcript::Prompt;
use gpui::{
    AnyElement, App, Bounds, Div, ElementId, FontWeight, Hsla, Pixels, Rems, ScrollHandle, SharedString,
    Window, div, prelude::*, px, rems,
};
use gpui_kit::component::{
    Sizable,
    button::Button,
    scroll::{Scrollbar, ScrollbarMode},
};

/// What scrolls inside of a card gets no lower than two lines. What is less high is there whole.
const LEAST: Rems = rems(3.25);

/// The bar of GPUI Kit doesn't show in less, whatever the size of the text is.
pub const LEAST_BAR: Pixels = px(63.);

/// So much of the first of several rows is always there, if there are more.
const MOST_FIRST: Rems = rems(6.);

/// Labels of buttons with more letters may not fit into a card of the narrowest tile.
const SHORT_LABEL: usize = 14;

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

/// The id of the card for this prompt.
pub fn card_id(prompt: &Prompt) -> SharedString {
    format!("asked-{}", prompt.id).into()
}

/// The parts of a card below each other.
pub fn card_parts() -> Div {
    div().flex().flex_col().gap_3()
}

pub fn card_title(text: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text.into())
}

/// A card above the message box. What it is about scrolls if it is high or if there is little space, and the buttons
/// below it stay in view.
pub struct Asking {
    /// It names what the card is for, so that the next one begins at its top, and gets no click that was meant for
    /// this one.
    pub id: SharedString,
    pub color: Hsla,
    pub title: Div,
    /// What it is about.
    pub content: Option<Div>,
    /// How high that can get.
    pub most: Rems,
    /// The buttons, and what has to stay beside them.
    pub answers: Option<Div>,
}

/// How high the parts of a card were when it was drawn the last time.
#[derive(Clone, Copy, Default, PartialEq)]
struct Heights {
    content: Pixels,
    /// All but the content.
    around: Pixels,
    /// The first row of the content.
    first: Pixels,
    /// How wide the content was.
    width: Pixels,
}

impl Asking {
    pub fn draw(self, window: &mut Window, cx: &mut App) -> AnyElement {
        let Self { id, color, title, content, most, answers } = self;
        // The card can't get lower than its least height, or its buttons would be below its edge. The layout can't tell
        // that, since it only knows how high all of the content is.
        let known =
            window.use_keyed_state((ElementId::from(id.clone()), "heights"), cx, |_, _| Heights::default());
        let heights = *known.read(cx);
        let look = Look::follow(id.clone(), window, cx);
        let least = least_content(heights, window);
        let measure = {
            let (known, look) = (known.clone(), look.clone());
            move |parts: Vec<Bounds<Pixels>>, window: &mut Window, cx: &mut App| {
                // The guard is the last of them.
                let [first, content, last, _] = parts[..] else { return };
                look.update(cx, |look, _| look.place(Part::Buttons, last));
                // The space and the line around all of it are a part of the card.
                let edge = rems(1.5).to_pixels(window.rem_size()) + px(2.);
                let around = last.bottom() - first.top() - content.size.height + edge;
                set(&known, Heights { around, ..*known.read(cx) }, window, cx);
            }
        };
        let content = content.map(|content| {
            let measure = move |parts: Vec<Bounds<Pixels>>, window: &mut Window, cx: &mut App| {
                let Some(content) = parts.first().map(|it| it.size.height) else { return };
                set(&known, Heights { content, ..*known.read(cx) }, window, cx);
            };
            // What scrolls isn't told how high its children are, so there is another element around the content.
            let content = div().child(content.flex().flex_col().gap_3()).on_children_prepainted(measure);
            scroll_box(id, div().child(content), -0.75, window, cx).min_h(least).max_h(most)
        });
        let card = card(color).flex().flex_col().gap_3().child(title.flex_none());
        let card = match content {
            Some(content) => card
                .min_h(heights.around + least)
                .on_children_prepainted(measure)
                .child(content)
                // Without buttons, this stands for them, and the space before it is that below the content.
                .child(answers.unwrap_or_else(div).flex_none()),
            None => card.children(answers.map(|it| it.flex_none())),
        };
        guard(card, &look).into_any_element()
    }
}

/// The least height of the card with this id, by what was drawn the last time. It doesn't depend on how much space there was.
pub fn least_height(id: &SharedString, window: &mut Window, cx: &mut App) -> Pixels {
    let key = (ElementId::from(id.clone()), "heights");
    let heights = *window.use_keyed_state(key, cx, |_, _| Heights::default()).read(cx);
    heights.around + least_content(heights, window)
}

/// How low what scrolls inside of a card can get.
fn least_content(heights: Heights, window: &Window) -> Pixels {
    heights.content.min(LEAST.to_pixels(window.rem_size()).max(LEAST_BAR))
}

/// Remembers the heights, and draws the card with them if they are others.
fn set(known: &gpui::Entity<Heights>, heights: Heights, window: &mut Window, cx: &mut App) {
    if *known.read(cx) != heights {
        known.update(cx, |known, _| *known = heights);
        window.on_next_frame(|window, _| window.refresh());
    }
}

/// Lets `area` scroll if there is less space than it needs. The bar is always there then, so that nobody agrees to
/// what is below without knowing of it. It stands `right` rems from the edge, in the space beside the area.
pub fn scroll_box(id: SharedString, area: Div, right: f32, window: &mut Window, cx: &mut App) -> Div {
    let handle = window.use_keyed_state(id.clone(), cx, |_, _| ScrollHandle::new()).read(cx).clone();
    let bar = Scrollbar::vertical(&handle).id((ElementId::from(id.clone()), "bar"));
    // The bar is drawn over the area, so that is wider than what is in it.
    let area = area.id(id).mr(rems(right)).pr(rems(-right));
    let area = area.min_h_0().overflow_y_scroll().track_scroll(&handle);
    let bar = div().absolute().inset_0().child(bar.mode(ScrollbarMode::Always));
    div().relative().min_h_0().flex().flex_col().child(area).child(bar)
}

/// How wide the `scrolling_rows` with this id were when they were drawn the last time.
pub fn rows_width(id: &'static str, window: &mut Window, cx: &mut App) -> Pixels {
    window.use_keyed_state((ElementId::from(id), "heights"), cx, |_, _| Heights::default()).read(cx).width
}

/// How high all of the `scrolling_rows` with this id were then, also those that were scrolled away. It doesn't depend on
/// how much space there was.
pub fn rows_height(id: &'static str, window: &mut Window, cx: &mut App) -> Pixels {
    window.use_keyed_state((ElementId::from(id), "heights"), cx, |_, _| Heights::default()).read(cx).content
}

/// Rows that scroll in a box with a space of `gap_3` at the right, where the bar is. They get `most` high, and give way in
/// a low tile, but not below the first row. Returns how low they can get, too.
pub fn scrolling_rows(
    id: &'static str,
    rows: Vec<AnyElement>,
    most: Rems,
    window: &mut Window,
    cx: &mut App,
) -> (Div, Pixels) {
    let known = window.use_keyed_state((ElementId::from(id), "heights"), cx, |_, _| Heights::default());
    let Heights { content, first, .. } = *known.read(cx);
    let least = content.min(first.min(MOST_FIRST.to_pixels(window.rem_size())).max(LEAST_BAR));
    let measure_first = {
        let known = known.clone();
        move |rows: Vec<Bounds<Pixels>>, window: &mut Window, cx: &mut App| {
            let first = rows.first().map_or(Pixels::ZERO, |it| it.size.height);
            set(&known, Heights { first, ..*known.read(cx) }, window, cx);
        }
    };
    let measure = move |parts: Vec<Bounds<Pixels>>, window: &mut Window, cx: &mut App| {
        let Some(size) = parts.first().map(|it| it.size) else { return };
        set(&known, Heights { content: size.height, width: size.width, ..*known.read(cx) }, window, cx);
    };
    let rows = div()
        .child(div().flex().flex_col().on_children_prepainted(measure_first).children(rows))
        .on_children_prepainted(measure);
    (scroll_box(id.into(), div().child(rows), -0.75, window, cx).min_h(least).max_h(most), least)
}

/// What is above a message box, such as cards. If even the least of them is higher than the tile, they scroll together, and the
/// message box stays.
/// With an `index`, it scrolls just as far as that card needs to be in view.
pub fn card_area(
    cards: Vec<AnyElement>,
    index: Option<usize>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Div> {
    let area = div().flex().flex_col().gap_2();
    if let Some(index) = index {
        // The one of `scroll_box`.
        let handle = window.use_keyed_state(SharedString::from("cards"), cx, |_, _| ScrollHandle::new());
        handle.read(cx).scroll_to_item(index);
    }
    (!cards.is_empty()).then(|| scroll_box("cards".into(), area.children(cards), -1., window, cx))
}
