//! What a second copy of the app shows instead of the chats, while the first one is open.

use crate::theme::{self, Theme};
use gpui::{Context, FontWeight, Window, div, prelude::*};
use gpui_kit::component::{
    Sizable,
    button::{Button, ButtonVariants},
};

pub struct Second;

impl Second {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        theme::install_text(cx);
        theme::install_mode(cx);
        theme::follow_system(window, cx);
        Self
    }
}

impl Render for Second {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let close = Button::new("close").primary().small().label("Close");
        let close = close.on_click(|_, window, _| window.remove_window());
        div()
            .size_full()
            .p_6()
            .flex()
            .flex_col()
            .justify_center()
            .gap_3()
            .bg(theme.background)
            .text_sm()
            .text_color(theme.text)
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child("Hermes is open already"))
            .child("Use the window that is open. Two at once would overwrite each other's messages.")
            .child(
                div()
                    .text_color(theme.muted)
                    .child("If you just closed it, it may still be saving. Then open it again in a moment."),
            )
            .child(div().flex().justify_end().child(close))
    }
}
