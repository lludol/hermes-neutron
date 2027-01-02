//! How the tab Today looks: five sections below each other, in one column that scrolls.

use super::{
    Today,
    rows::{Item, Row},
};
use crate::{
    ago::{ago, time_of_day, user_zone},
    board::{Instead, TaskPanel, known::Section},
    chat::kanban::profile,
    page,
    theme::{
        Theme, address_tooltip, arrow_icon, beside_text, clock_icon, icon_slot, loader, placeholder,
        profile_hue, status_dot, title_tooltip,
    },
    usage::{segments, warning},
};
use gpui::{
    AnyElement, Context, Div, FontWeight, Hsla, KeyDownEvent, Render, SharedString, Stateful, Window, div,
    list, prelude::*, px, relative, rems,
};
use gpui_kit::component::{
    Disableable, Icon, IconName, Selectable, Sizable,
    button::{Button, ButtonVariants},
};
use jiff::Timestamp;
use std::sync::Arc;

/// The most that the column takes of its tile, in rems. In a longer line, the eye loses what belongs together.
const WIDTH: f32 = 44.;

/// What a row has at its sides for the color under the pointer, in rems. So much closer to the edge is the list.
const AROUND: f32 = 0.5;

/// The least that is left of a long title, and the most that a category and an agent take, in rems. In a narrow tile, a
/// category takes only a part of the space that it shares with the title.
const LEAST_TITLE: f32 = 5.;
const MOST_PILL: f32 = 9.;
const PART_OF_PILL: f32 = 0.4;

/// From this width of the tile on, in rems, a line has the agent, and a box has all about its state in one line. Below it,
/// the words need the space.
const WITH_AGENT: f32 = 23.;
const MOST_AGENT: f32 = 8.;

/// A title with more letters than this can be cut.
const SHORT: usize = 10;

pub(super) fn color(section: Section, theme: Theme) -> Hsla {
    match section {
        Section::Needs => theme.warning,
        Section::Working => theme.accent,
        Section::Waiting | Section::Triage => theme.muted,
        Section::Done => theme.success,
    }
}

/// What a task belongs to. The same name always has the same color.
pub(super) fn pill(name: &SharedString, theme: Theme) -> Div {
    let color = theme.tag(profile_hue(name));
    div()
        .min_w_0()
        .max_w(rems(MOST_PILL))
        .truncate()
        .px_1p5()
        .rounded_sm()
        .line_height(rems(1.25))
        .text_xs()
        .text_color(color)
        .bg(color.opacity(0.15))
        .child(name.clone())
}

/// The title with the category beside it. Where it is narrow, the title gives way first, but something of it is left.
/// The tooltip has both whole, and the agent if the line `has_agent` not.
fn title(item: &Item, has_agent: bool, theme: Theme) -> Stateful<Div> {
    let agent = item.card.assignee.as_ref().filter(|_| !has_agent).map(|it| it.text());
    let more = item.tenant.clone().into_iter().chain(agent);
    let whole = more.fold(item.card.title.to_string(), |whole, more| format!("{whole} · {more}"));
    let title = div().truncate().child(item.card.title.clone());
    let title = match item.card.title.chars().count() > SHORT {
        true => title.flex_shrink(1000.).min_w(rems(LEAST_TITLE)),
        false => title.flex_none(),
    };
    div()
        .id("title")
        .flex()
        .flex_1()
        .items_center()
        .gap_2()
        .min_w_0()
        .child(title)
        .children(
            item.tenant.as_ref().map(|tenant| {
                div().flex().min_w_0().max_w(relative(PART_OF_PILL)).child(pill(tenant, theme))
            }),
        )
        .tooltip(title_tooltip(whole.into()))
}

/// A detail at the end of a line.
fn detail(text: String, theme: Theme) -> Div {
    div().flex_none().text_xs().text_color(theme.muted).child(text)
}

fn agent(item: &Item, theme: Theme) -> Option<Div> {
    let agent = item.card.assignee.as_ref()?;
    Some(profile(agent, theme).text_xs().max_w(rems(MOST_AGENT)))
}

/// The machine and the board, if there are several.
fn place(item: &Item, theme: Theme) -> Option<Div> {
    let place = item.place.clone()?;
    Some(div().min_w_0().max_w(rems(MOST_AGENT)).truncate().text_xs().text_color(theme.faint).child(place))
}

/// One line of text, with its sign at the height of the letters.
fn sign(icon: impl IntoElement) -> impl IntoElement {
    icon_slot().h(rems(1.25)).child(icon)
}

fn center(content: impl IntoElement) -> Div {
    div().flex().size_full().items_center().justify_center().child(content)
}

impl Today {
    fn header(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let is_gone = self.of.is_gone;
        let buttons =
            [("this-chat", "This chat", false), ("all", "All", true)].map(|(id, label, shows_all)| {
                let button =
                    Button::new(id).ghost().small().label(label).selected(self.of.is_for_all() == shows_all);
                let button = button.on_click(cx.listener(move |this, _, _, cx| this.show_all(shows_all, cx)));
                button.disabled(is_gone && !shows_all)
            });
        let title = div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child("Today");
        // It is one with its tab.
        page::bar(div().child(title).child(segments(buttons, theme)), WIDTH, theme).bg(theme.background)
    }

    fn head(
        &self,
        section: Section,
        count: usize,
        is_open: Option<bool>,
        is_first: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chevron = is_open.map(|is_open| {
            let icon = if is_open { IconName::ChevronDown } else { IconName::ChevronRight };
            beside_text().child(Icon::new(icon).xsmall().text_color(theme.muted))
        });
        let head = div()
            .id(section.label())
            .flex()
            .items_center()
            .gap_2()
            .px(rems(AROUND))
            .py_1()
            .rounded_md()
            .child(status_dot(color(section, theme)))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(section.label()))
            .child(div().text_color(theme.muted).child(count.to_string()))
            .child(div().flex_1())
            .children(chevron)
            .when(is_open.is_some(), |it| {
                it.cursor_pointer()
                    .hover(|style| style.bg(theme.hover))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(section, cx)))
            });
        div().when(!is_first, |it| it.pt_5()).pb_1().child(head).into_any_element()
    }

    /// A box for what only the user can set going again.
    fn needed(&self, item: &Arc<Item>, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let now = self.kanban.read(cx).now_of(&item.key.machine);
        let since = item.time.zip(now).map(|(since, now)| ago(since, now));
        let words =
            [Some(item.words.to_string()), since].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let reason = if item.is_asked {
            // As high as the two lines that mostly come.
            let line = |width| div().flex().items_center().h(rems(1.)).child(placeholder(width, theme));
            Some(div().child(line(18.)).child(line(11.)))
        } else {
            let text = div().text_xs().line_height(rems(1.)).line_clamp(2).text_ellipsis();
            (!item.text.is_empty()).then(|| text.child(item.text.clone()))
        };
        let answering = self.answering.get(&item.key).map(|it| it.place.clone());
        let can_answer =
            self.kanban.read(cx).source(&item.key.machine).is_some_and(|it| it.session.is_some());
        let button = answering.is_none().then(|| {
            let answered = item.clone();
            let button = Button::new("answer").primary().small().label("Answer").disabled(!can_answer);
            button.on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.open_answer(&answered, cx);
            }))
        });
        // Only what the field itself does isn't a click on the box.
        let field = answering.map(|place| {
            let is_ready = place.read(cx).answer().read(cx).task().is_some();
            let content = match is_ready {
                true => place.into_any_element(),
                false => div().flex().child(loader(12., theme.accent)).into_any_element(),
            };
            div().id("field").pt_1().on_click(|_, _, cx| cx.stop_propagation()).child(content)
        });
        // All of it is in one line, so that a few boxes leave space for what is below them.
        let words = div().flex_1().min_w_0().truncate().text_xs().text_color(theme.muted).child(words);
        let line = || div().flex().items_center().gap_2().min_w_0();
        let (place, agent) = (place(item, theme), agent(item, theme));
        let (state, end) = match self.space.width >= WITH_AGENT {
            true => (line().child(words).children(place).children(agent).children(button), None),
            false => {
                let end =
                    line().pt_1().children(button).child(div().flex_1()).children(place).children(agent);
                (line().child(words), Some(end))
            }
        };
        let text = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(title(item, true, theme))
            .child(state)
            .children(reason)
            .children(field)
            .children(end);
        let bell = sign(Icon::new(IconName::Bell).xsmall().text_color(theme.warning));
        let content = self
            .opens(item, Section::Needs, cx)
            .flex()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(theme.warning)
            .bg(theme.panel)
            .hover(|style| style.bg(theme.hover))
            .child(bell)
            .child(text);
        div().px(rems(AROUND)).pb_2().child(content).into_any_element()
    }

    /// A click anywhere on it shows all about the task.
    fn opens(&self, item: &Arc<Item>, section: Section, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = format!("task-{}-{}-{}", item.key.machine, item.key.board, item.key.id);
        let opened = item.clone();
        div()
            .id(SharedString::from(id))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| this.open_task(&opened, section, window, cx)))
    }

    fn line(&self, item: &Arc<Item>, section: Section, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let now = self.kanban.read(cx).now_of(&item.key.machine);
        let since = item.time.zip(now).map(|(since, now)| ago(since, now));
        let has_agent = self.space.width >= WITH_AGENT;
        let has_agents = matches!(section, Section::Working | Section::Needs | Section::Triage);
        let agent = agent(item, theme).filter(|_| has_agent);
        let first = div()
            .flex()
            .items_center()
            .gap_2()
            .min_w_0()
            .child(title(item, has_agent || !has_agents, theme))
            .children(place(item, theme));
        let (icon, lines) = match section {
            Section::Working | Section::Needs => {
                let time = since.map(|since| detail(since, theme));
                (sign(loader(12., theme.accent)).into_any_element(), first.children(agent).children(time))
            }
            Section::Waiting => {
                let words = (!item.words.is_empty()).then(|| {
                    let words = div().id("words").min_w_0().max_w(relative(0.5)).truncate();
                    let words = words.text_xs().text_color(theme.muted).child(item.words.clone());
                    words.tooltip(title_tooltip(item.words.clone()))
                });
                let icon = clock_icon().xsmall().text_color(theme.muted);
                (sign(icon).into_any_element(), first.children(words))
            }
            Section::Triage => {
                let time = since.map(|since| if since == "now" { since } else { format!("{since} ago") });
                let time = time.map(|time| detail(time, theme));
                let icon = crate::theme::circle_icon().xsmall().text_color(theme.muted);
                (sign(icon).into_any_element(), first.children(agent).children(time))
            }
            Section::Done => {
                let at = item.time.and_then(|at| Timestamp::from_second(at as i64).ok());
                let time = at.map(|at| detail(time_of_day(at, &user_zone()), theme));
                let icon = Icon::new(IconName::Check).xsmall().text_color(theme.success);
                (sign(icon).into_any_element(), first.children(time))
            }
        };
        let result =
            (section == Section::Done && (!item.text.is_empty() || item.link.is_some())).then(|| {
                let text = div().flex_1().min_w_0().truncate().child(item.text.clone());
                let link = item.link.clone().map(|url| {
                    let shown = div().id("address").flex_none().tooltip(address_tooltip(url.clone()));
                    let open = Button::new("open-link").ghost().xsmall().icon(arrow_icon());
                    shown.child(open.on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.open_url(&url);
                    }))
                });
                let line =
                    div().flex().items_center().gap_2().min_h(rems(1.25)).text_xs().text_color(theme.muted);
                line.child(text).children(link)
            });
        self.opens(item, section, cx)
            .flex()
            .gap_2()
            .w_full()
            .px(rems(AROUND))
            .py_1()
            .rounded_md()
            .hover(|style| style.bg(theme.hover))
            .child(icon)
            .child(div().flex_1().min_w_0().child(lines).children(result))
            .into_any_element()
    }

    fn row(&self, index: usize, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        match self.list.rows.get(index) {
            Some(Row::Head(section, count, is_open)) => {
                self.head(*section, *count, *is_open, index == 0, theme, cx)
            }
            Some(Row::Nothing(section)) => {
                let text = div().px(rems(AROUND)).py_1().text_xs().text_color(theme.muted);
                text.child(section.nothing()).into_any_element()
            }
            Some(Row::Item(Section::Needs, item)) => self.needed(item, theme, cx),
            Some(Row::Item(section, item)) => self.line(item, *section, theme, cx),
            Some(Row::Gap(_, height)) => div().h(px(*height)).into_any_element(),
            None => div().into_any_element(),
        }
    }

    /// The sections, or what is in their place.
    fn sections(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        match self.kanban.read(cx).without_boards() {
            Some(Instead::Loading) => return center(loader(16., theme.accent)),
            Some(Instead::Sentence(text)) => {
                return center(div().max_w(rems(32.)).text_center().text_color(theme.muted).child(text));
            }
            None if !self.has_looked => return center(loader(16., theme.accent)),
            None => {}
        }
        let gone = self.of.is_gone.then(|| {
            let text = div().flex_none().px(rems(AROUND)).pb_3().text_xs().text_color(theme.muted);
            text.child("The chat of this tab is gone, so here are the tasks of all chats.")
        });
        let draw = cx.processor(move |this, index: usize, _, cx| this.row(index, theme, cx));
        let notes: Vec<_> =
            self.kanban.read(cx).notes().into_iter().map(|note| warning(note, theme)).collect();
        // They are at the lower edge, so that nothing moves when one comes or goes.
        let notes = (!notes.is_empty())
            .then(|| div().flex().flex_none().flex_col().gap_2().px(rems(AROUND)).py_3().children(notes));
        let rows = list(self.list.state.clone(), draw).flex_1().min_h_0().w_full();
        div().flex().flex_col().size_full().pt_3().children(gone).child(rows).children(notes)
    }
}

impl Render for Today {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        // The rows have other heights with another size of the text.
        if std::mem::replace(&mut self.measured_with, window.rem_size()) != window.rem_size() {
            self.list.state.remeasure();
        }
        self.look_for_cursor(window, cx);
        let side = page::SIDE - AROUND;
        let content = match self.panel(true, theme, cx) {
            Some(panel) => {
                let place = div().size_full().px(rems(AROUND)).pt_4().pb(rems(page::SIDE));
                place.child(panel)
            }
            None => self.sections(theme, cx),
        };
        let content = div().size_full().max_w(rems(WIDTH + AROUND * 2.)).mx_auto().child(content);
        div()
            .flex()
            .flex_col()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let is_escape = event.keystroke.key == "escape" && !event.keystroke.modifiers.modified();
                if is_escape && (this.close_task(cx) || this.close_answer(window, cx)) {
                    cx.stop_propagation();
                }
            }))
            .child(self.header(theme, cx))
            .child(div().flex_1().min_h_0().px(rems(side)).child(content))
    }
}
