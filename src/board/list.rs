//! The board as a list: all columns below each other, and a task is one line. What a line says is decided here, for the
//! width of the list.

use super::{
    Kanban,
    cards::{Card, Column, Placed},
    machine::Machine,
};
use crate::{
    chat::kanban::profile,
    ids::ProfileId,
    theme::{Theme, icon_slot, title_tooltip},
};
use gpui::{AnyElement, Context, Div, SharedString, div, prelude::*, relative, rems};
use gpui_kit::component::{Icon, IconName, Sizable};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// How the user wants to see the board.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    #[default]
    List,
    Board,
}

impl View {
    pub const ALL: [Self; 2] = [Self::List, Self::Board];

    pub fn label(self) -> &'static str {
        match self {
            Self::List => "List",
            Self::Board => "Board",
        }
    }
}

/// From these widths of the list on, in rems, a line has the time, the agent and the machine. Below them, the title needs
/// the space.
const WITH_TIME: f32 = 20.;
const WITH_AGENT: f32 = 26.;
const WITH_MACHINE: f32 = 36.;

/// The width of the agent and of the machine, and the least of the time, so that they are below each other.
const NAME: f32 = 6.;
const TIME: f32 = 5.25;

/// What the line of a task says.
#[derive(Debug, PartialEq)]
struct Line {
    needs_user: bool,
    word: Option<SharedString>,
    machine: Option<SharedString>,
    agent: Option<ProfileId>,
    time: Option<SharedString>,
    /// The second line, which only a blocked task has.
    below: Option<SharedString>,
    /// The whole title, and what the line has no space for.
    tooltip: SharedString,
}

/// The line of a card in a list of this `width`. The `machine` is there only if there are several.
fn line(card: &Card, machine: Option<SharedString>, now: Option<f64>, width: f32) -> Line {
    let needs_user = card.column == Column::Blocked;
    let time = card.time.zip(now).map(|(time, now)| SharedString::from(time.text(now)));
    let (has_time, has_agent) = (width >= WITH_TIME, width >= WITH_AGENT);
    let has_machine = width >= WITH_MACHINE;
    let hidden = [
        // It is cut where there is little space.
        card.word.clone().filter(|_| !has_agent),
        machine.clone().filter(|_| !has_machine),
        card.assignee.as_ref().map(|it| it.text()).filter(|_| !has_agent),
        time.clone().filter(|_| !has_time),
    ];
    let hidden: Vec<_> = hidden.into_iter().flatten().collect();
    let tooltip = match hidden.is_empty() {
        true => card.title.clone(),
        false => format!("{}\n{}", card.title, hidden.join(" · ")).into(),
    };
    Line {
        needs_user,
        word: card.word.clone(),
        machine: machine.filter(|_| has_machine),
        agent: card.assignee.clone().filter(|_| has_agent),
        time: time.filter(|_| has_time),
        below: Some(card.text.clone()).filter(|text| needs_user && !text.is_empty()),
        tooltip,
    }
}

/// What is before the text of a line or a head, so that all texts of the list begin at the same place.
pub(super) fn start(sign: Option<impl IntoElement>) -> impl IntoElement {
    icon_slot().children(sign)
}

impl Kanban {
    pub(super) fn line_row(
        &self,
        placed: &Placed,
        width: f32,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Placed { machine, card } = placed;
        let now = self.machines.iter().find(|it| it.source.id == *machine).and_then(Machine::now);
        let name = self.machine_name(machine);
        let has_machines = name.is_some();
        let line = line(card, name, now, width);
        let bell = line.needs_user.then(|| Icon::new(IconName::Bell).xsmall().text_color(theme.warning));
        let detail = |text: SharedString| div().flex_none().text_xs().text_color(theme.muted).child(text);
        let column = || div().flex().flex_none().w(rems(NAME)).text_xs();
        let machine_column = (has_machines && width >= WITH_MACHINE).then(|| {
            let name = line.machine.map(|it| div().min_w_0().truncate().child(it));
            column().text_color(theme.faint).children(name)
        });
        let agent = (width >= WITH_AGENT)
            .then(|| column().children(line.agent.as_ref().map(|it| profile(it, theme))));
        let time = (width >= WITH_TIME).then(|| {
            let time = detail(line.time.unwrap_or_default());
            time.flex().justify_end().min_w(rems(TIME))
        });
        let first = div()
            .flex()
            .items_center()
            .gap_2()
            .child(start(bell))
            .child(
                div()
                    .id("title")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(card.title.clone())
                    .tooltip(title_tooltip(line.tooltip)),
            )
            .children(
                line.word
                    .map(|word| detail(word).mr_1().max_w(relative(0.3)).truncate().text_color(theme.text)),
            )
            .children(machine_column)
            .children(agent)
            .children(time);
        let second = line.below.map(|text| {
            let text = div().flex_1().min_w_0().truncate().text_xs().text_color(theme.muted).child(text);
            div().flex().gap_2().child(start(None::<Div>)).child(text)
        });
        let is_open = self.is_open(machine, &card.id);
        let (machine, opened) = (machine.clone(), Arc::clone(card));
        div()
            .id(SharedString::from(format!("line-{machine}-{}", card.id)))
            .w_full()
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .map(|it| match is_open {
                true => it.bg(theme.accent.opacity(0.14)),
                false => it.hover(|style| style.bg(theme.hover)),
            })
            .child(first)
            .children(second)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_task(machine.clone(), Arc::clone(&opened), window, cx);
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{super::cards::Board, *};
    use crate::{random, transcript::one_line};
    use proptest::prelude::*;
    use serde_json::{Value, json};

    const WIDE: f32 = 60.;

    fn card(status: &str, more: Value) -> Card {
        let mut task = json!({"id": "t_1", "title": "Water the roses", "status": status, "assignee": "work",
            "created_at": 400, "current_run_started_at": 700, "completed_at": 940, "body": "All of them."});
        task.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let board = json!({"columns": [{"name": status, "tasks": [task]}]});
        Card::clone(&Board::parse(&board).unwrap().cards[0])
    }

    #[test]
    fn a_line_says_what_its_section_does_not() {
        let says = |status: &str| {
            let line = line(&card(status, json!({})), None, Some(1000.), WIDE);
            assert_eq!((line.agent, line.machine), (Some("work".into()), None), "{status}");
            assert_eq!(line.tooltip, "Water the roses", "{status}");
            let text = |it: Option<SharedString>| it.unwrap_or_default().to_string();
            (line.needs_user, text(line.word), text(line.time), text(line.below))
        };
        let all = [
            ("blocked", true, "", "Made 10m ago", "All of them."),
            ("running", false, "", "Running 5m", ""),
            ("review", false, "Review", "Running 5m", ""),
            ("triage", false, "Triage", "Made 10m ago", ""),
            ("scheduled", false, "Scheduled", "Made 10m ago", ""),
            ("todo", false, "", "Made 10m ago", ""),
            ("ready", false, "", "Made 10m ago", ""),
            ("on_hold", false, "On hold", "Made 10m ago", ""),
            ("done", false, "", "Done 1m ago", ""),
        ];
        for (status, needs_user, word, time, below) in all {
            assert_eq!(says(status), (needs_user, word.into(), time.into(), below.into()), "{status}");
        }
    }

    #[test]
    fn what_is_missing_has_no_place() {
        let bare = card("blocked", json!({"assignee": null, "body": null, "created_at": null}));
        for width in [5., WIDE] {
            let line = line(&bare, None, Some(1000.), width);
            assert_eq!((line.agent, line.time, line.below), (None, None, None));
            assert_eq!(line.tooltip, "Water the roses");
        }
        // The clock of the machine isn't known.
        assert_eq!(line(&card("done", json!({})), None, None, WIDE).time, None);
    }

    #[test]
    fn the_title_keeps_its_space_and_the_tooltip_says_the_rest() {
        let says = |width: f32| {
            let line = line(&card("triage", json!({})), Some("Home".into()), Some(1000.), width);
            let has = (line.machine.is_some(), line.agent.is_some(), line.time.is_some());
            (has, line.tooltip.strip_prefix("Water the roses").unwrap().to_owned())
        };
        assert_eq!(says(WITH_MACHINE), ((true, true, true), String::new()));
        assert_eq!(says(WITH_AGENT), ((false, true, true), "\nHome".into()));
        assert_eq!(says(WITH_TIME), ((false, false, true), "\nTriage · Home · work".into()));
        // A tile of 300 pixels with a text of 20.
        assert_eq!(says(12.5), ((false, false, false), "\nTriage · Home · work · Made 10m ago".into()));
    }

    #[test]
    fn an_endless_title_stays_one_line() {
        let title = "Water the roses\n\u{2028}".repeat(50_000);
        let line = line(&card("blocked", json!({"title": title, "body": title})), None, Some(1000.), WIDE);
        assert!(line.tooltip.chars().count() < 400 && !line.tooltip.contains('\n'));
        assert!(line.below.unwrap().chars().count() < 10_000);
    }

    const MARKS: &[&str] = &["- [ ] ", "](", "**", "# ", "```rust\n", "t_1"];

    proptest! {
        #[test]
        fn random_text_has_two_lines_at_most(
            title in random::text(MARKS),
            text in random::text(MARKS),
            status in random::text(MARKS),
            width in 1_f32..120.,
        ) {
            let card = card("blocked", json!({"title": title, "body": text, "assignee": title}));
            let line = line(&card, Some("Home".into()), Some(1000.), width);
            prop_assert!(!line.below.unwrap_or_default().contains(['\n', '\r']));
            let (first, rest) = line.tooltip.split_once('\n').unwrap_or((&line.tooltip, ""));
            prop_assert!(first == &*card.title && !rest.contains('\n'));
            // Nothing is lost: what the line leaves out is in the tooltip.
            let agent = one_line(&title);
            prop_assert!(line.agent.is_some() || agent.is_empty() || rest.contains(&*ProfileId::new(agent).text()));
            let other = super::line(&super::tests::card("x", json!({"status": status, "body": text})), None, None, width);
            prop_assert!(other.below.is_none() || status.trim() == "blocked");
        }
    }
}
