//! What a page of its own has, which is in the place of the list and the tiles, with only the rail beside it: the usage
//! and the settings.

use crate::theme::{BAR_HEIGHT, RAIL_WIDTH, Theme};
use gpui::{Div, Window, div, prelude::*, rems};

/// The space at the sides of a page, in rems.
pub const SIDE: f32 = 1.25;

/// How much space the content of a page has, in rems. It never takes more than `most`.
pub fn width(most: f32, window: &Window) -> f32 {
    let window = window.viewport_size().width / window.rem_size();
    (window - RAIL_WIDTH.0 - SIDE * 2.).clamp(1., most)
}

/// The bar at the top of a page. What is in it is centered as the content below it, which has the same `most`.
pub fn bar(content: Div, most: f32, theme: Theme) -> Div {
    let content = content.w_full().max_w(rems(most)).mx_auto().flex().items_center().gap_1();
    div()
        .flex()
        .flex_none()
        .items_center()
        .px(rems(SIDE))
        .h(BAR_HEIGHT)
        .relative()
        .bg(theme.panel)
        .child(div().absolute().bottom_0().left_0().right_0().h_px().bg(theme.border))
        .child(content)
}
