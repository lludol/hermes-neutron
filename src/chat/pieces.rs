//! The small parts that the chats and the groups are drawn with.

use super::cards::{Asking, card_buttons, card_title};
use crate::theme::{Theme, selectable};
use gpui::{
    AnyElement, App, ClipboardItem, Div, HighlightStyle, Hsla, SharedString, Stateful, Window, div,
    prelude::*, rems,
};
use gpui_kit::{
    base::SelectableText,
    component::{
        ActiveTheme, IconName, Sizable,
        button::{Button, ButtonVariants},
        menu::{ContextMenuExt, PopupMenuItem},
    },
};
use std::ops::Range;

/// A file that goes with the next message.
pub fn chip(icon: impl IntoElement, name: SharedString, size: Option<SharedString>, theme: Theme) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .max_w(rems(16.25))
        .p_1()
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .text_xs()
        .child(icon)
        .child(div().min_w_0().truncate().child(name))
        .children(size.map(|size| div().flex_none().text_color(theme.muted).child(size)))
}

pub fn remove(id: impl Into<gpui::ElementId>) -> Button {
    Button::new(id).ghost().xsmall().icon(IconName::Close).tooltip("Remove")
}

/// The centered column that everything in the chat keeps to.
pub fn column() -> Div {
    div().w_full().max_w(rems(57.)).mx_auto()
}

pub fn failure(error: SharedString, retry: Button, theme: Theme) -> Div {
    card(theme.error)
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        // In a narrow tile, the button is below the text.
        .child(div().flex_1().flex_basis(rems(10.)).min_w_0().text_color(theme.error).child(error))
        .child(retry)
}

pub fn card(color: Hsla) -> Div {
    div().p_3().rounded_md().border_1().border_color(color.opacity(0.5)).bg(color.opacity(0.08))
}

/// Says what became of a message that Hermes may not have.
pub struct UnsentCard {
    /// It names the message.
    pub id: SharedString,
    pub title: &'static str,
    pub why: Option<SharedString>,
    /// What the user can do about it.
    pub about: &'static str,
    /// The names of its files.
    pub files: String,
    pub text: String,
    pub buttons: Vec<Button>,
}

impl UnsentCard {
    pub fn draw(self, theme: Theme, window: &mut Window, cx: &mut App) -> AnyElement {
        let Self { id, title, why, about, files, text, buttons } = self;
        let content = div()
            .child(about)
            .when(!files.is_empty(), |it| it.child(div().text_xs().text_color(theme.muted).child(files)))
            .when(!text.is_empty(), |it| it.child(selectable("unsent", text)))
            // It can be a code that says nothing to the user, so it comes last.
            .children(why.map(|why| div().text_color(theme.error).child(why)));
        let (content, answers) = (Some(content), Some(card_buttons().children(buttons)));
        let (title, color) = (card_title(title), theme.highlight);
        Asking { id, color, title, content, most: rems(15.), answers }.draw(window, cx)
    }
}

/// The box of a text as it is.
pub fn code_box(theme: Theme, cx: &gpui::App) -> Div {
    let font = cx.theme().mono_font_family.clone();
    div().p_2().rounded_sm().bg(theme.raised).font_family(font).text_xs()
}

/// Text as it is, in a box.
pub fn code(id: impl Into<gpui::ElementId>, text: String, theme: Theme, cx: &gpui::App) -> Stateful<Div> {
    marked_code(id, text, Vec::new(), theme, cx)
}

/// Text as it is, in a box, with colors for parts of it.
pub fn marked_code(
    id: impl Into<gpui::ElementId>,
    text: String,
    marks: Vec<(Range<usize>, HighlightStyle)>,
    theme: Theme,
    cx: &gpui::App,
) -> Stateful<Div> {
    let id = id.into();
    let text = selectable(id.clone(), text).highlights(marks);
    code_box(theme, cx).id((id, "box")).overflow_y_scroll().child(text)
}

/// Where the buttons of a message of the user are.
pub enum Buttons {
    Beside(Div),
    /// Beside the last message, which has its time and can have three: Reply, Edit and Send again.
    Last(Div),
    /// Below it, in a tile that has no space for them beside its words.
    Below(Div),
}

pub fn user_message(
    files: Vec<AnyElement>,
    quote: Option<AnyElement>,
    text: Option<SelectableText>,
    buttons: Option<Buttons>,
    // What the menu of the bubble copies, with the key of the message.
    copy: Option<(u64, String)>,
    theme: Theme,
) -> impl IntoElement {
    let bubble = (quote.is_some() || text.is_some()).then(|| {
        let bubble = div().min_w_0().max_w(rems(45.)).px_3().py_2().rounded_md().bg(theme.raised);
        let bubble = bubble.flex().flex_col().gap_1().children(quote).children(text);
        match copy {
            Some((key, words)) => {
                let menu = bubble.id(("bubble", key)).context_menu(move |menu, _, _| {
                    let words = words.clone();
                    let item = PopupMenuItem::new("Copy message");
                    menu.item(item.on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(words.clone()));
                    }))
                });
                menu.into_any_element()
            }
            None => bubble.into_any_element(),
        }
    });
    let (buttons, least, is_below) = match buttons {
        None => (None, 4., false),
        Some(Buttons::Beside(row)) => (Some(row), 4.25, false),
        Some(Buttons::Last(row)) => (Some(row), 6.75, false),
        Some(Buttons::Below(row)) => (Some(row), 0., true),
    };
    let buttons = buttons.map(|it| it.invisible().group_hover("question", |style| style.visible()));
    // The buttons have their place even if they aren't there, or the text would move when they come. A row
    // of its own keeps the text from being cut off in a narrow tile.
    let place = div().flex().justify_end().items_center().pr_1().children(buttons);
    let bubble = bubble.map(|bubble| {
        let row = div().group("question").flex().w_full();
        match is_below {
            true => row.flex_col().items_end().child(bubble).child(place),
            false => row.child(place.flex_1().min_w(rems(least))).child(bubble),
        }
    });
    div().flex().flex_col().items_end().gap_2().children(files).children(bubble)
}

pub fn elapsed(seconds: f64) -> String {
    let seconds = seconds.max(0.) as u64;
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, seconds) => format!("{minutes}m {seconds:02}s"),
        (hours, minutes, _) => format!("{hours}h {minutes:02}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::elapsed;

    #[test]
    fn elapsed_time_is_short() {
        assert_eq!([-1., 59.9, 61., 7260.].map(elapsed), ["0s", "59s", "1m 01s", "2h 01m"]);
    }
}
