//! The list that opens above a message box while the user types an `@`: the agents of a group, or the files of a
//! chat. It looks and works the same in both. What is in it, and what a row writes, is up to the view.

use crate::theme::{Theme, scaled, title_tooltip};
use gpui::{
    Bounds, Context, Deferred, Div, ElementId, MouseButton, MouseDownEvent, Pixels, ScrollHandle,
    SharedString, Stateful, Window, deferred, div, prelude::*, px, rems,
};
use gpui_kit::{
    base::ElementExt,
    component::{
        ThemeStyled,
        input::{Enter, Escape, IndentInline, MoveDown, MoveUp},
    },
};
use std::{cell::Cell, rc::Rc};

/// Where the message box is in the window. The list is above it.
pub type Place = Rc<Cell<Bounds<Pixels>>>;

/// A view with such a list. Each of these stops the key if the list takes it.
pub trait Suggests: Sized + 'static {
    /// Enter and Tab.
    fn take_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Up and Down.
    fn step(&mut self, is_down: bool, cx: &mut Context<Self>);
    /// Escape.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// The user pressed outside of the list and the message box.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>);
}

/// Whether a word can begin after a text. An address such as `a@b.c` names nothing.
pub fn starts_word(before: &str) -> bool {
    let is_start = |it: char| it.is_whitespace() || "([{<\"'“‘„«".contains(it);
    before.chars().next_back().is_none_or(is_start)
}

/// The place `by` rows further, around at the ends.
pub fn around(chosen: usize, is_down: bool, count: usize) -> usize {
    (chosen + if is_down { 1 } else { count - 1 }) % count
}

/// Gives the box around the message the keys of the list.
pub fn with_keys<V: Suggests>(composer: Div, place: &Place, cx: &mut Context<V>) -> Div {
    let place = place.clone();
    composer
        .relative()
        .on_prepaint(move |bounds, _, _| place.set(bounds))
        .capture_action(cx.listener(|this: &mut V, enter: &Enter, window, cx| {
            // With Shift, it is a new line as always.
            if !enter.shift {
                this.take_chosen(window, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &IndentInline, window, cx| this.take_chosen(window, cx)))
        .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(true, cx)))
        .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(false, cx)))
        .capture_action(cx.listener(|this, _: &Escape, window, cx| this.escape(window, cx)))
}

/// A row of the list, with `about` in its tooltip. `choose` is for the pointer on it, and says whether it wasn't
/// chosen before. There is one chosen row, for the pointer and the keys. It doesn't follow a pointer that rests.
pub fn row<V: Suggests>(
    id: impl Into<ElementId>,
    about: SharedString,
    is_chosen: bool,
    theme: Theme,
    choose: impl Fn(&mut V) -> bool + 'static,
    cx: &mut Context<V>,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .h(rems(2.))
        .px_1()
        .rounded_md()
        .cursor_pointer()
        .tooltip(title_tooltip(about))
        .when(is_chosen, |row| row.bg(theme.hover))
        // The cursor stays in the text.
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_mouse_move(cx.listener(move |this, _, _, cx| {
            if choose(this) {
                cx.notify();
            }
        }))
}

/// The list itself, above the message box.
pub fn list<V: Suggests>(
    id: &'static str,
    rows: Vec<impl IntoElement>,
    scroll: &ScrollHandle,
    place: &Place,
    cx: &mut Context<V>,
) -> Deferred {
    // With the space around it, it ends below the top of the window.
    let height = (place.get().top() - scaled(px(16.), cx) - px(8.)).clamp(px(64.), px(420.));
    let list =
        div().id(id).flex().flex_col().max_h(height).overflow_y_scroll().track_scroll(scroll).children(rows);
    let list = div().w(rems(24.)).max_w_full().p_1().popover_style(cx).occlude().child(list);
    // A press on a blank place doesn't take the cursor away. In the box, its buttons close the list themselves.
    let place = place.clone();
    let list = list.on_mouse_down_out(cx.listener(move |this, press: &MouseDownEvent, window, cx| {
        if !place.get().contains(&press.position) {
            this.leave(window, cx);
        }
    }));
    deferred(div().absolute().left_0().bottom_full().w_full().pb_2().child(list))
}
