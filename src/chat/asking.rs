//! The card of a question that a click can agree to. What it is about scrolls if there is little space, and the
//! buttons below it stay in view.

use super::{card, cards::scroll_area};
use gpui::{
    AnyElement, App, Bounds, Div, ElementId, Hsla, Pixels, Rems, SharedString, Window, div, prelude::*, rems,
};

/// The least height of what it is about, which is two lines.
const LEAST: Rems = rems(3.);

pub struct Asking {
    /// It names the prompt, so that the next one begins at its top.
    pub id: SharedString,
    pub color: Hsla,
    pub title: Div,
    /// What it is about.
    pub content: Div,
    /// How high that can get.
    pub most: Rems,
    /// The buttons, and what has to stay beside them.
    pub answers: AnyElement,
}

impl Asking {
    pub fn draw(self, window: &mut Window, cx: &mut App) -> Div {
        let Self { id, color, title, content, most, answers } = self;
        // The card can't get lower than this, or its buttons would be below its edge. The layout can't tell, since it
        // only knows how high the whole content is. So this is from the last time that it was drawn.
        let least = window.use_keyed_state((ElementId::from(id.clone()), "least"), cx, |_, _| None::<Pixels>);
        let known = *least.read(cx);
        let measure = move |parts: Vec<Bounds<Pixels>>, window: &mut Window, cx: &mut App| {
            let [title, content, answers] = parts[..] else { return };
            let around = answers.bottom() - title.top() - content.size.height;
            // The space and the line around all of it are a part of the card.
            let height = Some(around + (LEAST + rems(1.625)).to_pixels(window.rem_size()));
            if *least.read(cx) != height {
                least.update(cx, |least, _| *least = height);
                window.on_next_frame(|window, _| window.refresh());
            }
        };
        card(color)
            .map(|card| if let Some(height) = known { card.min_h(height) } else { card.min_h_0() })
            .flex()
            .flex_col()
            .gap_3()
            .on_children_prepainted(measure)
            .child(div().flex_none().child(title))
            .child(scroll_area(id, content, window, cx).min_h(LEAST).max_h(most))
            .child(div().flex_none().child(answers))
    }
}
