//! What the settings, the kanban board and the usage have in common: their space, and their bar. The settings are in the
//! place of the list and the tiles, with only the rail beside them. The two others are tabs.

use crate::theme::{BAR_HEIGHT, RAIL_WIDTH, Theme};
use gpui::{Div, Window, div, prelude::*, rems};
use gpui_kit::component::{
    IconName, Sizable,
    button::{Button, ButtonVariants},
};

/// The space at the sides of a page, in rems.
pub const SIDE: f32 = 1.25;

pub const FULL: &str = "Full width";
pub const BACK: &str = "Back beside the chats";

/// From this width of a tile on, there are words on the button that takes it back.
const WORDS: f32 = 60.;

/// The tile that a page is drawn for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Space {
    /// How wide it is, in rems.
    pub width: f32,
    /// It covers the list and the other tiles.
    pub is_full: bool,
}

/// How wide all is that is beside the rail, in rems.
pub fn beside_rail(window: &Window) -> f32 {
    window.viewport_size().width / window.rem_size() - RAIL_WIDTH.0
}

/// How much space the content of a page has in a `place` of this width, in rems. It never takes more than `most`.
pub fn width(most: f32, place: f32) -> f32 {
    (place - SIDE * 2.).clamp(1., most)
}

/// Puts a tab over the list and the other tiles, or back beside them.
pub fn full_button(space: Space) -> Button {
    let button = Button::new("full").ghost().small();
    match space.is_full {
        false => button.icon(IconName::Maximize).tooltip(FULL),
        true => {
            let button = button.icon(IconName::Minimize);
            if space.width < WORDS { button.tooltip(BACK) } else { button.label(BACK).tooltip("Escape") }
        }
    }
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
