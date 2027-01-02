//! How the kanban boards look. What stands beside what goes by the width of their tile, up to `WIDTH`, as in the usage.

use super::{
    Kanban, KanbanEvent, TaskPanel,
    cards::{self, Column, Placed, Row},
    list::{View, start},
    machine::{Instead, Machine, instead},
};
use crate::{
    chat::kanban::profile,
    page,
    theme::{Theme, button_text, loader, status_dot, title_tooltip},
    usage::{segments, warning},
};
use gpui::{
    AnyElement, Context, Div, FontWeight, Hsla, KeyDownEvent, Render, SharedString, Window, div, list,
    prelude::*, px, rems,
};
use gpui_kit::component::{
    IconName, Selectable, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use std::sync::Arc;

/// The most that the page takes of its tile, the space between its parts, and the least width of a column, in rems.
const WIDTH: f32 = 110.;
const GAP: f32 = 1.;
const LEAST_COLUMN: f32 = 11.;

/// The most that the name of a choice takes, the least that it has in the bar, and what the rest of the bar needs. If all
/// don't fit into the bar, the choices have a line of their own below it.
const CHOICE: f32 = 14.;
const LEAST_CHOICE: f32 = 11.;
const REST: f32 = 15.;

/// From this width on, the bar has space for a word about the connection.
const WITH_STATUS: f32 = 14.;

/// Below this width, the profile of a card and its time don't fit beside each other.
const TIGHT: f32 = 12.;

/// How much of the page the panel has.
const PANEL: f32 = 0.4;

/// The least width of the list beside the panel, in rems.
const LEAST_LIST: f32 = 32.;

/// What is beside each other.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    Columns,
    /// The columns below each other, in one list of cards or of lines.
    List,
    /// The columns or the list with the panel at their side.
    Both,
    /// Only the panel, since there is no space for the columns too.
    Panel,
}

/// What the panel leaves of this width.
fn beside_panel(width: f32) -> f32 {
    width * (1. - PANEL) - GAP
}

fn shape(view: View, width: f32, is_open: bool) -> Shape {
    if view == View::List {
        return match is_open {
            true if beside_panel(width) >= LEAST_LIST => Shape::Both,
            true => Shape::Panel,
            false => Shape::List,
        };
    }
    let has_space = |width: f32| width >= LEAST_COLUMN * 4. + GAP * 3.;
    match is_open {
        true if has_space(beside_panel(width)) => Shape::Both,
        true => Shape::Panel,
        false if has_space(width) => Shape::Columns,
        false => Shape::List,
    }
}

pub(super) fn color(column: Column, theme: Theme) -> Hsla {
    match column {
        Column::Blocked => theme.warning,
        Column::Running => theme.accent,
        Column::ToDo => theme.muted,
        Column::Done => theme.success,
    }
}

fn head(column: Column, count: usize, theme: Theme) -> Div {
    head_with(status_dot(color(column, theme)), column, count, theme)
}

fn head_with(sign: impl IntoElement, column: Column, count: usize, theme: Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .pb_2()
        .child(sign)
        .child(div().font_weight(FontWeight::SEMIBOLD).child(column.label()))
        .child(div().text_color(theme.muted).child(count.to_string()))
}

/// A button with a list of which one is chosen. The first is all of them, if there is such a choice.
fn choices<T: Clone + PartialEq + 'static>(
    id: impl Into<gpui::ElementId>,
    about: &'static str,
    chosen: T,
    all: Vec<(SharedString, T)>,
    choose: fn(&mut Kanban, T, &mut Context<Kanban>),
    width: f32,
    cx: &mut Context<Kanban>,
) -> AnyElement {
    let label = all.iter().find(|(_, it)| *it == chosen).map(|(name, _)| name.clone()).unwrap_or_default();
    let label = button_text(label);
    let button =
        Button::new(id).outline().small().max_w(rems(width.min(CHOICE))).child(label).dropdown_caret(true);
    let this = cx.weak_entity();
    let menu = button.tooltip(about).dropdown_menu(move |menu, _, _| {
        all.iter().fold(menu.max_h(px(420.)).scrollable(true), |menu, (name, choice)| {
            let (this, is_chosen, choice) = (this.clone(), *choice == chosen, choice.clone());
            let item = PopupMenuItem::new(name.clone()).checked(is_chosen);
            menu.item(item.on_click(move |_, _, cx| {
                this.update(cx, |this, cx| choose(this, choice.clone(), cx)).ok();
            }))
        })
    });
    menu.into_any_element()
}

impl Kanban {
    /// The name of a machine, if several have a board.
    pub(super) fn machine_name(&self, id: &SharedString) -> Option<SharedString> {
        let machine = self.machines.iter().find(|it| it.source.id == *id)?;
        let count = self.machines.iter().filter(|it| it.has_board == Some(true)).count();
        (count > 1).then(|| machine.source.name.clone())
    }

    pub(super) fn has_tight_cards(&self) -> bool {
        page::width(WIDTH, self.space.width) < TIGHT
    }

    /// The agent, the board of each machine that has several, and the machine. What gives no choice isn't there.
    fn choices(&self, width: f32, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut agents = cards::agents(&self.shown());
        // It stays, also where it has no tasks any more.
        agents.extend(self.agent.clone());
        let agents = agents.into_iter().map(|it| (it.text(), Some(it)));
        let agents: Vec<_> = std::iter::once(("All agents".into(), None)).chain(agents).collect();
        let mut buttons = Vec::new();
        if agents.len() > 1 {
            let chosen = self.agent.clone();
            buttons.push(choices("agent", "Choose an agent", chosen, agents, Self::choose_agent, width, cx));
        }
        let is_shown = |it: &&Machine| self.machine.as_ref().is_none_or(|id| it.source.id == *id);
        for machine in self.machines.iter().filter(is_shown).filter(|it| it.boards.list.len() > 1) {
            let id = &machine.source.id;
            let prefix = self.machine_name(id).map(|name| format!("{name}: ")).unwrap_or_default();
            let board = |(slug, name): &(String, SharedString)| {
                (format!("{prefix}{name}").into(), (id.clone(), slug.clone()))
            };
            let all = machine.boards.list.iter().map(board).collect();
            let choose = |this: &mut Self, (id, slug): (SharedString, String), cx: &mut Context<Self>| {
                this.choose_board(&id, slug, cx);
            };
            let button_id = SharedString::from(format!("board-{id}"));
            buttons.push(choices(
                button_id,
                "Choose a board",
                (id.clone(), machine.slug()),
                all,
                choose,
                width,
                cx,
            ));
        }
        let with_tasks = self
            .machines
            .iter()
            .filter(|it| self.machine.as_ref() == Some(&it.source.id) || !it.cards().is_empty());
        let machines = with_tasks.map(|it| (it.source.name.clone(), Some(it.source.id.clone())));
        let machines: Vec<_> = std::iter::once(("All machines".into(), None)).chain(machines).collect();
        if machines.len() > 2 || self.machine.is_some() {
            let chosen = self.machine.clone();
            buttons.push(choices(
                "machine",
                "Choose a machine",
                chosen,
                machines,
                Self::choose_machine,
                width,
                cx,
            ));
        }
        buttons
    }

    fn header(&self, choices: Vec<AnyElement>, theme: Theme, cx: &mut Context<Self>) -> Div {
        let mut boards = self.machines.iter().filter(|it| it.has_board != Some(false)).peekable();
        let is_live = boards.peek().is_some() && boards.all(|it| it.is_live && it.error.is_none());
        let status = match self.machines.iter().any(Machine::is_loading) {
            true => Some("Loading…"),
            false => is_live.then_some("Live"),
        };
        let width = page::width(WIDTH, self.space.width);
        let refresh = Button::new("refresh").ghost().small().icon(IconName::RefreshCw).tooltip("Refresh");
        let full = page::full_button(self.space);
        // Where only the panel is there either way, it would change nothing that can be seen.
        let changes = View::ALL.iter().any(|view| shape(*view, width, self.open.is_some()) != Shape::Panel);
        let views = View::ALL.map(|view| {
            let button = Button::new(view.label()).ghost().small().label(view.label());
            button
                .selected(self.view == view)
                .on_click(cx.listener(move |this, _, _, cx| this.choose_view(view, cx)))
        });
        let status_place = div().flex_1().min_w_0().truncate().text_xs().text_color(theme.muted);
        let status = status_place.children(status.filter(|_| width >= WITH_STATUS));
        let content = div()
            .child(status)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(changes.then(|| segments(views, theme)))
                    .children(choices),
            )
            .child(refresh.on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
            .child(full.on_click(cx.listener(|_, _, _, cx| cx.emit(KanbanEvent::Full))));
        // It is one with its tab.
        page::bar(content, WIDTH, theme).bg(theme.background)
    }

    fn card_row(&self, placed: &Placed, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Placed { machine, card } = placed;
        let is_open = self.is_open(machine, &card.id);
        let border = match card.column {
            _ if is_open => theme.accent,
            Column::Blocked => theme.warning,
            _ => theme.border,
        };
        let now = self.machines.iter().find(|it| it.source.id == *machine).and_then(Machine::now);
        let time = card.time.zip(now).map(|(time, now)| time.text(now));
        let detail = || div().flex_none().text_color(theme.muted);
        let names = self
            .machine_name(machine)
            .map(|name| div().min_w_0().truncate().text_color(theme.faint).child(name).into_any_element())
            .into_iter()
            .chain(card.assignee.as_ref().map(|it| profile(it, theme).into_any_element()));
        let last = div()
            .flex()
            .when(self.has_tight_cards(), |it| it.flex_wrap())
            .items_center()
            .gap_x_2()
            .text_xs()
            .children(names)
            .child(div().flex_1())
            .children(card.word.clone().map(|word| detail().text_color(theme.text).child(word)))
            .children(time.map(|time| detail().child(time)));
        let text = (!card.text.is_empty()).then(|| {
            div().text_xs().text_color(theme.muted).line_clamp(2).text_ellipsis().child(card.text.clone())
        });
        let (machine, opened) = (machine.clone(), card.clone());
        let card = div()
            .id(SharedString::from(format!("card-{machine}-{}", card.id)))
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(theme.panel)
            .cursor_pointer()
            .map(|it| match is_open {
                true => it.bg(theme.accent.opacity(0.14)),
                false => it.hover(|style| style.bg(theme.hover)),
            })
            .child(
                div()
                    .id("title")
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(card.title.clone())
                    .tooltip(title_tooltip(card.title.clone())),
            )
            .children(text)
            .child(last)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_task(machine.clone(), Arc::clone(&opened), window, cx);
            }));
        div().w_full().pb_2().child(card).into_any_element()
    }

    /// The same as `row` in the list, where a task is a line.
    fn row_of_list(&self, row: &Row, is_first: bool, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let width = page::width(WIDTH, self.space.width);
        let width = if self.open.is_some() { beside_panel(width) } else { width };
        let below_head = || div().flex().gap_2().px_2().child(start(None::<Div>));
        match row {
            Row::Head(column, count) => {
                let dot = start(Some(status_dot(color(*column, theme))));
                let head = head_with(dot, *column, *count, theme).px_2().pb_1();
                head.when(!is_first, |it| it.pt_4()).into_any_element()
            }
            Row::Card(placed) => self.line_row(placed, width, theme, cx),
            Row::Nothing(_) | Row::Older(_) => {
                below_head().child(self.row(row, is_first, theme, cx)).into_any_element()
            }
        }
    }

    fn row(&self, row: &Row, is_first: bool, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        match row {
            Row::Head(column, count) => {
                div().when(!is_first, |it| it.pt_4()).child(head(*column, *count, theme)).into_any_element()
            }
            Row::Card(placed) => self.card_row(placed, theme, cx),
            Row::Nothing(_) => div().text_xs().text_color(theme.muted).child("No tasks").into_any_element(),
            Row::Older(count) => {
                let button = Button::new("older").ghost().small().label("Show older");
                let button = button.tooltip(SharedString::from(format!("{count} more")));
                let button = button.on_click(cx.listener(|this, _, _, cx| this.show_older(cx)));
                div().flex().pb_2().child(button).into_any_element()
            }
        }
    }

    /// The rows of one column, or of all of them below each other.
    fn list(&self, place: Option<usize>, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let of = move |this: &Self, index| {
            place.map_or(&this.all, |place| &this.columns[place]).rows.get::<usize>(index).cloned()
        };
        let state = place.map_or(&self.all, |index| &self.columns[index]).state.clone();
        let draw = cx.processor(move |this, index: usize, _, cx| match of(this, index) {
            Some(row) if place.is_none() && this.view == View::List => {
                this.row_of_list(&row, index == 0, theme, cx)
            }
            Some(row) => this.row(&row, index == 0, theme, cx),
            None => div().into_any_element(),
        });
        list(state, draw).flex_1().min_h_0().w_full().into_any_element()
    }

    fn beside(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let counts = Column::ALL.map(|column| {
            let count = self.all.rows.iter().find_map(|row| match row {
                Row::Head(it, count) if *it == column => Some(*count),
                _ => None,
            });
            count.unwrap_or_default()
        });
        let columns = Column::ALL.into_iter().enumerate().map(|(index, column)| {
            let list = self.list(Some(index), theme, cx);
            let content = div().flex().flex_col().flex_1().flex_basis(px(0.)).min_w_0().h_full();
            content.child(head(column, counts[index], theme)).child(list)
        });
        div().flex().gap(rems(GAP)).size_full().min_w_0().children(columns.collect::<Vec<_>>())
    }

    /// What is in place of the columns, if there is nothing to put into them.
    fn instead(&self, theme: Theme) -> Option<AnyElement> {
        let has_cards = || self.all.rows.iter().any(|row| matches!(row, Row::Card(_)));
        let text = match instead(&self.machines) {
            Some(Instead::Loading) => {
                let center = div().flex().size_full().items_center().justify_center();
                return Some(center.child(loader(16., theme.accent)).into_any_element());
            }
            Some(Instead::Sentence(text)) => text,
            None if has_cards() => return None,
            None => match &self.agent {
                Some(agent) => format!("{agent} has no tasks here."),
                None => "There are no tasks on this board.".into(),
            },
        };
        let text = div().max_w(rems(32.)).text_center().text_color(theme.muted).child(text);
        Some(div().flex().size_full().items_center().justify_center().child(text).into_any_element())
    }
}

impl Render for Kanban {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        // The rows have other heights with another size of the text.
        if std::mem::replace(&mut self.measured_with, window.rem_size()) != window.rem_size() {
            self.columns.iter().chain([&self.all]).for_each(|it| it.state.remeasure());
        }
        let width = page::width(WIDTH, self.space.width);
        let shape = shape(self.view, width, self.open.is_some());
        // They are for the cards.
        let mut choices = if shape == Shape::Panel { Vec::new() } else { self.choices(width, cx) };
        let count = choices.len() as f32;
        let is_wide = width >= LEAST_CHOICE * count + REST;
        if is_wide && width < CHOICE * count + REST {
            choices = self.choices((width - REST) / count, cx);
        }
        let (in_bar, below) = if is_wide { (choices, Vec::new()) } else { (Vec::new(), choices) };
        let below = (!below.is_empty()).then(|| div().flex().flex_none().flex_wrap().gap_2().children(below));
        let notes = match instead(&self.machines) {
            // That says it already.
            Some(_) => Vec::new(),
            None => self.machines.iter().filter_map(Machine::note).map(|it| warning(it, theme)).collect(),
        };
        let columns = match shape {
            Shape::Panel => None,
            _ if let Some(instead) = self.instead(theme) => Some(instead),
            _ if shape == Shape::List || self.view == View::List => {
                let list = self.list(None, theme, cx);
                Some(div().flex().flex_col().size_full().child(list).into_any_element())
            }
            _ => Some(self.beside(theme, cx).into_any_element()),
        };
        let panel = self.panel(shape == Shape::Panel, theme, cx).map(|panel| {
            let place = div().h_full().min_w_0().pb(rems(page::SIDE));
            match shape {
                Shape::Panel => place.flex_1(),
                _ => place.flex_none().w(rems(width * PANEL)),
            }
            .child(panel)
        });
        let parts = div()
            .flex()
            .flex_1()
            .min_h_0()
            .gap(rems(GAP))
            .children(columns.map(|it| div().flex_1().min_w_0().h_full().child(it)))
            .children(panel);
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .max_w(rems(WIDTH))
            .mx_auto()
            .children(below)
            .children(notes)
            .child(parts);
        div()
            .flex()
            .flex_col()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let is_escape = event.keystroke.key == "escape" && !event.keystroke.modifiers.modified();
                if is_escape && this.close_task(cx) {
                    // Only the next one leaves the full width.
                    cx.stop_propagation();
                }
            }))
            .child(self.header(in_bar, theme, cx))
            .child(div().flex_1().min_h_0().px(rems(page::SIDE)).pt_4().child(content))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shape_goes_by_the_space() {
        // The widths of the page at 3440, 1720, 1200 and 600 pixels with text of 14 pixels, and at 1200 with 20.
        let shapes = [110., 110., 80.2, 37.3, 54.5]
            .map(|width| (shape(View::Board, width, false), shape(View::Board, width, true)));
        let (wide, narrow) = ((Shape::Columns, Shape::Both), (Shape::List, Shape::Panel));
        assert_eq!(shapes, [wide, wide, wide, narrow, (Shape::Columns, Shape::Panel)]);
    }

    #[test]
    fn a_list_needs_less_space_than_the_columns() {
        let shapes = [110., 80.2, 54.5, 45., 12.5]
            .map(|width| (shape(View::List, width, false), shape(View::List, width, true)));
        let (wide, narrow) = ((Shape::List, Shape::Both), (Shape::List, Shape::Panel));
        assert_eq!(shapes, [wide, wide, narrow, narrow, narrow]);
    }
}
