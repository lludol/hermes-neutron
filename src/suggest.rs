//! The list that opens above a message box while the user types an `@` or a command: the agents of a group, or the files
//! or the commands of a chat. It looks and works the same in all. What is in it, and what a row writes, is up to the view.

use crate::theme::{Theme, scaled, title_tooltip};
use gpui::{
    AnyElement, App, Bounds, Context, Deferred, Div, ElementId, MouseButton, MouseDownEvent, Pixels, Rems,
    ScrollHandle, SharedString, Stateful, UniformListScrollHandle, Window, deferred, div, prelude::*, px,
    rems, uniform_list,
};
use gpui_kit::{
    base::ElementExt,
    component::{
        ThemeStyled,
        input::{Enter, Escape, IndentInline, MoveDown, MoveUp},
    },
};
use std::{cell::Cell, ops::Range, rc::Rc};

/// How high a row is.
const ROW: Rems = rems(2.);

/// Where the message box is in the window. The list is above it.
pub type Place = Rc<Cell<Bounds<Pixels>>>;

/// A view with such a list. Each of these stops the key if the list takes it.
pub trait Suggests: Sized + 'static {
    /// Enter, and Tab unless `complete` is for that.
    fn take_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Tab.
    fn complete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.take_chosen(window, cx);
    }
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
        .capture_action(cx.listener(|this, _: &IndentInline, window, cx| this.complete(window, cx)))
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
        .h(ROW)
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
    let height = most_height(place, cx);
    let list =
        div().id(id).flex().flex_col().max_h(height).overflow_y_scroll().track_scroll(scroll).children(rows);
    above(list.into_any_element(), place, cx)
}

/// The same for a list that can be long. `row` draws one of its `count` rows, if it can be seen.
pub fn long_list<V: Suggests, R: IntoElement>(
    id: &'static str,
    count: usize,
    scroll: &UniformListScrollHandle,
    place: &Place,
    window: &Window,
    cx: &mut Context<V>,
    row: impl Fn(&mut V, usize, &mut Context<V>) -> R + 'static,
) -> Deferred {
    let height = (ROW.to_pixels(window.rem_size()) * count as f32).min(most_height(place, cx));
    let rows = cx.processor(move |this, range: Range<usize>, _, cx| {
        range.map(|index| row(this, index, cx)).collect::<Vec<_>>()
    });
    above(uniform_list(id, count, rows).track_scroll(scroll).h(height).into_any_element(), place, cx)
}

/// With the space around it, a list ends below the top of the window.
fn most_height(place: &Place, cx: &App) -> Pixels {
    (place.get().top() - scaled(px(16.), cx) - px(8.)).clamp(px(64.), px(420.))
}

fn above<V: Suggests>(list: AnyElement, place: &Place, cx: &mut Context<V>) -> Deferred {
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
