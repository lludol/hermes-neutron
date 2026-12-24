//! The line above the message box that says how far Hermes is with its to-do list, and the list itself.

use super::{
    ChatView, Phase,
    background::line_that_opens,
    cards::{LEAST_BAR, scroll_box},
};
use crate::{
    lazy::{Heights, LazyColumn},
    theme::{Theme, arrow_icon, circle_icon, icon_slot, title_tooltip, todo_icon},
    todo::{Item, State, Todos},
    transcript::Event,
};
use gpui::{AnyElement, App, Bounds, Context, Pixels, Rems, SharedString, Window, div, prelude::*, rems};
use gpui_kit::component::{Icon, IconName, Sizable, tooltip::Tooltip};
use serde_json::Value;
use std::{cell::RefCell, rc::Rc};

/// Where the children of an element are.
type Parts = Vec<Bounds<Pixels>>;

/// How high the line is.
const LINE: Rems = rems(1.5);

/// A tile has no space for the line if it is lower than this: the message box with the line about access to the
/// computer, what Hermes does now, and the line itself.
const LEAST: Rems = rems(13.);

/// The least height of a card with a question and its choices, with the space below it.
const CARD: Rems = rems(12.);

/// The part of it that is above the message box: what Hermes does now, the line, and the space around them.
const ABOVE: Rems = rems(5.5);

/// Parts of parts of parts don't go further to the right, where a narrow tile has no space.
const MAX_DEPTH: usize = 3;

#[derive(Default)]
pub(super) struct Plan {
    todos: Todos,
    is_open: bool,
    /// Those of the items, of which only the ones in view are drawn.
    heights: Rc<RefCell<Heights>>,
    drawn: Drawn,
}

/// How high the parts of the tile were when it was drawn the last time. None of them depends on whether the list or
/// its line is there, or the two would come and go.
#[derive(Clone, Copy, Default, PartialEq)]
struct Drawn {
    /// All of it, without the bar for searching.
    tile: Option<Pixels>,
    /// The message box with all that is in it, such as a long draft, files and what runs in the background, and the
    /// errors above it. The queue isn't in it, since that gives way, so its height would depend on the line.
    below: Pixels,
    /// All items of the list, also those that aren't in view.
    items: Pixels,
}

impl Drawn {
    /// What is left for the list once everything else has its space. If it is less than nothing, there is no space for
    /// the line either. `queue` is how high the queue wants to be, so that the line goes before a message of it does.
    fn space(&self, has_cards: bool, queue: Pixels, rem: Pixels) -> Pixels {
        let Some(tile) = self.tile else { return Pixels::ZERO };
        let card = if has_cards { CARD.to_pixels(rem) } else { Pixels::ZERO };
        tile - LEAST.to_pixels(rem).max(ABOVE.to_pixels(rem) + queue + self.below + card)
    }

    /// Below this, the list is cut off without a bar that says so.
    fn least_list(&self) -> Pixels {
        self.items.min(LEAST_BAR)
    }
}

impl Plan {
    /// The text may have another size.
    pub(super) fn forget_heights(&self) {
        self.heights.borrow_mut().forget_all();
    }

    fn changed(&mut self) {
        self.is_open &= !self.todos.is_empty();
        self.forget_heights();
        self.heights.borrow_mut().resize(self.todos.items().len());
    }
}

impl ChatView {
    /// Takes the list of the chat that was just read.
    pub(super) fn read_todos(&mut self, snapshot: &Value, events: &[Event]) {
        let todos = Todos::read(snapshot, events);
        if self.plan.todos != todos {
            self.plan.todos = todos;
            self.plan.changed();
        }
    }

    /// Follows an event, and returns whether there is something else to show.
    pub(super) fn follow_todos(&mut self, event: &Event) -> bool {
        let has_changed = self.plan.todos.follow(event);
        if has_changed {
            self.plan.changed();
        }
        has_changed
    }

    /// A list that is done stays until the turn is over. So it goes together with the line that says what Hermes does,
    /// and the messages move once and not twice.
    pub(super) fn end_todos(&mut self) {
        if self.transcript.phase != Phase::Working && !self.plan.todos.is_empty() && self.plan.todos.is_over()
        {
            self.plan.todos = Todos::default();
            self.plan.changed();
        }
    }

    /// Remembers how high the tile is, from where its parts are.
    pub(super) fn follow_tile(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(Parts, &mut Window, &mut App) + 'static {
        self.follow_heights(cx, |drawn, parts| {
            // The last two are the messages and all that is below them.
            if let [.., messages, last] = parts {
                drawn.tile = Some(last.bottom() - messages.top());
            }
        })
    }

    /// Remembers how high all is that comes after the line and the queue.
    pub(super) fn follow_below(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(Parts, &mut Window, &mut App) + 'static {
        self.follow_heights(cx, |drawn, parts| {
            if let (Some(first), Some(last)) = (parts.first(), parts.last()) {
                drawn.below = last.bottom() - first.top();
            }
        })
    }

    fn follow_heights(
        &self,
        cx: &mut Context<Self>,
        read: fn(&mut Drawn, &[Bounds<Pixels>]),
    ) -> impl Fn(Parts, &mut Window, &mut App) + 'static {
        let this = cx.weak_entity();
        move |parts, window, cx| {
            let has_changed = this.update(cx, |this, _| {
                let before = this.plan.drawn;
                read(&mut this.plan.drawn, &parts);
                this.plan.drawn != before
            });
            if has_changed.unwrap_or(false) {
                window.on_next_frame(|window, _| window.refresh());
            }
        }
    }

    /// Says what of the list is being done, and how much of it is. A click shows all of it. In a very low tile, it
    /// leaves the space to the message box and to what Hermes asks.
    pub(super) fn todo_line(
        &self,
        has_cards: bool,
        queue: Pixels,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Plan { todos, is_open, heights, drawn } = &self.plan;
        let (done, all) = todos.progress();
        let space = drawn.space(has_cards, queue, window.rem_size());
        if all == 0 || space < Pixels::ZERO {
            return None;
        }
        // A list can be left over from a turn that ended before it was done.
        let is_working = self.gateway.is_some()
            && self.transcript.phase == Phase::Working
            && self.transcript.lost.is_none();
        let text = match todos.current().filter(|_| is_working) {
            Some(current) => current,
            None if todos.is_over() => "All done".into(),
            None => "To-do list".into(),
        };
        let text = SharedString::from(text);
        let count = Some(format!("{done} of {all}"));
        let line = line_that_opens("todos", todo_icon().xsmall(), text.clone(), count, Some(*is_open), theme);
        let line = line.flex_none().tooltip(title_tooltip(text)).on_click(cx.listener(|this, _, _, cx| {
            this.plan.is_open = !this.plan.is_open;
            cx.notify();
        }));
        let least = drawn.least_list();
        let list = (*is_open && space >= least).then(|| {
            let items = todos.items().clone();
            let row = move |index: usize, window: &mut Window, _: &mut App| {
                row(index, &items[index], is_working, theme, window)
            };
            // What scrolls isn't told how high its children are, so there is another element around them.
            let items = div().child(LazyColumn::new(heights.clone(), row));
            let items = items.on_children_prepainted(self.follow_heights(cx, |drawn, parts| {
                drawn.items = parts.first().map_or(Pixels::ZERO, |items| items.size.height);
            }));
            scroll_box("todo-list".into(), div().child(items), 0., window, cx).min_h(least).max_h(rems(13.75))
        });
        // The list gives way before the cards do, but not so far that nothing says that there is more.
        let least = LINE.to_pixels(window.rem_size()) + if list.is_some() { least } else { Pixels::ZERO };
        let plan = div().flex().flex_col().text_xs().text_color(theme.muted);
        let plan = plan.min_h(least).overflow_hidden().flex_shrink(1000.);
        Some(plan.child(line).children(list).into_any_element())
    }
}

fn row(index: usize, item: &Item, is_working: bool, theme: Theme, window: &Window) -> AnyElement {
    let (icon, color) = match item.state {
        State::Open => (circle_icon(), theme.muted),
        State::Doing => (arrow_icon(), if is_working { theme.accent } else { theme.muted }),
        State::Done => (Icon::new(IconName::Check), theme.success),
        State::Cancelled => (Icon::new(IconName::Minus), theme.muted),
    };
    let is_over = matches!(item.state, State::Done | State::Cancelled);
    // Nothing is in progress while Hermes does nothing.
    let name = if item.state == State::Doing && !is_working { "Started" } else { item.state.name() };
    let sign = div()
        .id(("todo", index))
        .flex()
        .flex_none()
        .h(window.line_height())
        .child(icon_slot().child(icon.xsmall().text_color(color)))
        .tooltip(move |window, cx| Tooltip::new(name).build(window, cx));
    div()
        .w_full()
        .flex()
        .items_start()
        .gap_2()
        .py(rems(0.125))
        // The bar is drawn over the end of it.
        .pr_4()
        .pl(rems(0.5 + item.depth.min(MAX_DEPTH) as f32))
        .child(sign)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(if is_over { theme.muted } else { theme.text })
                .child(item.text.clone()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::px;

    const REM: Pixels = px(16.);

    /// The heights are in rems.
    fn drawn(tile: f32, below: f32) -> Drawn {
        let height = |rem: f32| rems(rem).to_pixels(REM);
        Drawn { tile: Some(height(tile)), below: height(below), items: px(0.) }
    }

    fn has_line(tile: f32, below: f32, has_cards: bool) -> bool {
        drawn(tile, below).space(has_cards, Pixels::ZERO, REM) >= Pixels::ZERO
    }

    #[test]
    fn the_line_gives_way_to_what_is_below_it() {
        // An empty message box. Its tile keeps the space for the line about access to the computer.
        assert!(has_line(13., 5.5, false));
        assert!(!has_line(12.9, 5.5, false));
        // Nine more rows of a draft, or as much of files or of what runs in the background.
        assert!(!has_line(13., 5.5 + 9. * 1.25, false));
        assert!(!has_line(22., 5.5 + 9. * 1.25, false));
        assert!(has_line(22.5, 5.5 + 9. * 1.25, false));
    }

    #[test]
    fn a_card_needs_its_space_too() {
        assert!(has_line(23., 5.5, true));
        assert!(!has_line(22.9, 5.5, true));
        assert!(!has_line(23., 5.5 + 9. * 1.25, true), "with a long draft");
        assert!(has_line(23., 5.5 + 9. * 1.25, false), "without the card");
    }

    #[test]
    fn the_line_goes_before_the_queue_scrolls() {
        let queue = rems(6.).to_pixels(REM);
        let has_line = |tile, has_cards| drawn(tile, 5.5).space(has_cards, queue, REM) >= Pixels::ZERO;
        assert!(has_line(17., false) && !has_line(16.9, false));
        assert!(has_line(29., true) && !has_line(28.9, true), "a card needs its space besides");
    }

    #[test]
    fn all_of_it_grows_with_the_text() {
        let tile = Drawn { tile: Some(px(23. * 16.)), below: px(17. * 16.), items: px(0.) };
        assert!(tile.space(false, Pixels::ZERO, REM) >= Pixels::ZERO);
        assert!(tile.space(false, Pixels::ZERO, px(20.)) < Pixels::ZERO);
    }

    #[test]
    fn the_list_is_there_whole_or_with_its_bar() {
        assert_eq!(Drawn { items: px(23.), ..Drawn::default() }.least_list(), px(23.));
        assert_eq!(Drawn { items: px(2000.), ..Drawn::default() }.least_list(), LEAST_BAR);
    }
}
