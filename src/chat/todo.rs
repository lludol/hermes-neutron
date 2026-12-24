//! The line above the message box that says how far Hermes is with its to-do list, and the list itself.

use super::{ChatView, Phase, background::line_that_opens, cards::scroll_box, space::Wants};
use crate::{
    lazy::{Heights, LazyColumn},
    theme::{Theme, arrow_icon, circle_icon, icon_slot, title_tooltip, todo_icon},
    todo::{Item, State, Todos},
    transcript::Event,
};
use gpui::{AnyElement, App, Context, Pixels, Rems, SharedString, Window, div, prelude::*, rems};
use gpui_kit::component::{Icon, IconName, Sizable, tooltip::Tooltip};
use serde_json::Value;
use std::{cell::RefCell, rc::Rc};

/// How high the line is.
const LINE: Rems = rems(1.5);

/// Parts of parts of parts don't go further to the right, where a narrow tile has no space.
const MAX_DEPTH: usize = 3;

#[derive(Default)]
pub(super) struct Plan {
    todos: Todos,
    is_open: bool,
    /// Those of the items, of which only the ones in view are drawn.
    heights: Rc<RefCell<Heights>>,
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

    /// Says what of the list is being done, and how much of it is. A click shows all of it. In a very low tile, it
    /// leaves the space to the message box and to what Hermes asks.
    pub(super) fn todo_line(
        &self,
        wants: Wants,
        queue: Pixels,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Plan { todos, is_open, heights } = &self.plan;
        let (done, all) = todos.progress();
        let space = self.sizes.space(wants, queue, window.rem_size());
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
        // Without space for the list, the line has no arrow and takes no click, since nothing would open.
        let least = self.sizes.least_list(todos.items().len(), window.rem_size());
        let can_open = space >= least;
        let is_open = can_open.then_some(*is_open);
        let line = line_that_opens("todos", todo_icon().xsmall(), text.clone(), count, is_open, theme);
        let line = line.flex_none().tooltip(title_tooltip(text)).when(can_open, |line| {
            line.on_click(cx.listener(|this, _, _, cx| {
                this.plan.is_open = !this.plan.is_open;
                cx.notify();
            }))
        });
        let list = (is_open == Some(true)).then(|| {
            let items = todos.items().clone();
            let row = move |index: usize, window: &mut Window, _: &mut App| {
                row(index, &items[index], is_working, theme, window)
            };
            // What scrolls isn't told how high its children are, so there is another element around them.
            let items = div().child(LazyColumn::new(heights.clone(), row));
            let items =
                items.on_children_prepainted(self.follow_height(cx, |drawn, height| drawn.items = height));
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
