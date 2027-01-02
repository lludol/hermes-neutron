//! What is on a kanban board: its cards in the four columns of the page, and the rows of a column. It knows nothing of
//! the connection.

use crate::{
    ago::ago,
    ids::{KanbanId, ProfileId},
    kanban::facts::Facts,
    quote,
    transcript::{list, one_line, string},
};
use gpui::{ListAlignment, ListOffset, ListState, SharedString, px};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    hash::Hash,
    sync::Arc,
};

/// The most characters of a title, and of a word for a state that the app doesn't know. The panel has the whole title.
const MOST_TITLE: usize = 300;
const MOST_WORD: usize = 24;
const MOST_TENANT: usize = 100;

/// How many cards of “Done” are listed at first, and how many more with each click.
pub const PAGE: usize = 20;

/// A column of the page. Hermes has more of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Column {
    Blocked,
    Running,
    ToDo,
    Done,
}

impl Column {
    /// In the order of the page.
    pub const ALL: [Self; 4] = [Self::Blocked, Self::Running, Self::ToDo, Self::Done];

    pub fn label(self) -> &'static str {
        match self {
            Self::Blocked => "Blocked",
            Self::Running => "Running",
            Self::ToDo => "To do",
            Self::Done => "Done",
        }
    }

    /// Where Hermes has a task, and a word for that if the column doesn't say it. Another Hermes can have more states, and
    /// those are to do.
    fn of(status: &str) -> Option<(Self, Option<SharedString>)> {
        Some(match status {
            // Hermes lists them only if it is asked to.
            "archived" => return None,
            "blocked" => (Self::Blocked, None),
            "running" => (Self::Running, None),
            "review" => (Self::Running, Some("Review".into())),
            "triage" => (Self::ToDo, Some("Triage".into())),
            "scheduled" => (Self::ToDo, Some("Scheduled".into())),
            "todo" | "ready" => (Self::ToDo, None),
            "done" => (Self::Done, None),
            other => (Self::ToDo, word(other)),
        })
    }
}

/// A word of Hermes for a person: `in_progress` is “In progress”.
fn word(name: &str) -> Option<SharedString> {
    let name = one_line(&name.replace(['_', '-'], " "));
    let mut letters = name.chars();
    let first = letters.next()?;
    Some(cut(&(first.to_uppercase().collect::<String>() + letters.as_str()), MOST_WORD).into())
}

/// The start of a text, with a sign if there is more.
fn cut(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => text[..end].trim_end().to_owned() + "…",
        None => text.to_owned(),
    }
}

/// The start of a text in one line, without the signs of Markdown.
pub fn plain(text: &str) -> String {
    // Only the start is shown, and a text can have any length.
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty()).take(8);
    let lines = lines.map(|line| {
        let line = cut(line, 1000);
        let line = ["- ", "* ", "+ "].iter().find_map(|sign| line.strip_prefix(sign)).unwrap_or(&line);
        let line = ["[ ] ", "[x] "].iter().find_map(|sign| line.strip_prefix(sign)).unwrap_or(line);
        without_addresses(line)
    });
    quote::plain(&lines.collect::<Vec<_>>().join("\n"))
}

/// A link or a picture is only its label.
fn without_addresses(line: &str) -> String {
    let (mut labels, mut rest) = (String::new(), line);
    while let Some(middle) = rest.find("](") {
        let (Some(start), Some(length)) = (rest[..middle].rfind('['), rest[middle..].find(')')) else {
            break;
        };
        let before = &rest[..start];
        labels.push_str(before.strip_suffix('!').unwrap_or(before));
        labels.push_str(&rest[start + 1..middle]);
        rest = &rest[middle + length + 1..];
    }
    labels + rest
}

/// The one time of a card, by the clock of its machine. A small card of Hermes doesn't say when a task was blocked or
/// done, so then it is when it was made.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Time {
    Running(f64),
    Made(f64),
    Done(f64),
}

impl Time {
    pub fn text(self, now: f64) -> String {
        let (word, then) = match self {
            Self::Running(then) => ("Running", then),
            Self::Made(then) => ("Made", then),
            Self::Done(then) => ("Done", then),
        };
        match (self, ago(then, now)) {
            (Self::Running(_), time) if time == "now" => "Just started".into(),
            (Self::Running(_), time) => format!("{word} {time}"),
            (_, time) if time == "now" => format!("{word} just now"),
            (_, time) => format!("{word} {time} ago"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub id: KanbanId,
    pub title: SharedString,
    /// The start of what its last run said, or else of the task.
    pub text: SharedString,
    pub assignee: Option<ProfileId>,
    pub column: Column,
    /// What the column doesn't say.
    pub word: Option<SharedString>,
    pub time: Option<Time>,
}

impl Card {
    fn parse(task: &Value, column: &str) -> Option<Self> {
        let id = string(task, "id").trim();
        if id.is_empty() {
            return None;
        }
        // Hermes puts a state that it doesn't know itself into another column.
        let status = Some(string(task, "status").trim()).filter(|it| !it.is_empty()).unwrap_or(column);
        let (column, word) = Column::of(status)?;
        let time = |key: &str| task[key].as_f64().filter(|at| *at > 0.);
        let running = || time("current_run_started_at").filter(|_| column == Column::Running);
        let done = || time("completed_at").filter(|_| column == Column::Done);
        let title = one_line(string(task, "title"));
        let text = [string(task, "latest_summary"), string(task, "body")].map(plain);
        let assignee = one_line(string(task, "assignee"));
        Some(Self {
            id: KanbanId::new(id.to_owned()),
            title: if title.is_empty() { id.to_owned() } else { cut(&title, MOST_TITLE) }.into(),
            text: text.into_iter().find(|it| !it.is_empty()).unwrap_or_default().into(),
            assignee: (!assignee.is_empty()).then(|| ProfileId::new(assignee)),
            column,
            word,
            time: running()
                .map(Time::Running)
                .or_else(|| done().map(Time::Done))
                .or_else(|| time("created_at").map(Time::Made)),
        })
    }
}

/// How much of the text of a task a small card has.
const SMALL_BODY: usize = 200;

/// What a card says besides what the page shows of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Brief {
    pub card: Arc<Card>,
    /// The column of Hermes.
    pub status: String,
    /// What blocked it last. It stays when the task goes on.
    pub kind: String,
    /// What the task belongs to.
    pub tenant: Option<SharedString>,
    pub made_at: Option<f64>,
    /// Since when it runs now, and not when it ran first.
    pub runs_since: Option<f64>,
    /// Other tasks have to be done before.
    pub has_before: bool,
    /// What its last run said, or the start of it.
    pub result: String,
    /// Only a whole card has them.
    pub facts: Option<Facts>,
}

impl Brief {
    fn new(card: Arc<Card>, task: &Value, column: &str) -> Self {
        let text = |key: &str| string(task, key).trim();
        let time = |key: &str| task[key].as_f64().filter(|at| at.is_finite() && *at > 0.);
        let status = if text("status").is_empty() { column } else { text("status") };
        let tenant = cut(&one_line(text("tenant")), MOST_TENANT);
        Self {
            card,
            status: status.to_owned(),
            kind: text("block_kind").to_owned(),
            tenant: (!tenant.is_empty()).then(|| tenant.into()),
            made_at: time("created_at"),
            runs_since: time("current_run_started_at"),
            has_before: task["link_counts"]["parents"].as_u64().is_some_and(|count| count > 0),
            result: text("latest_summary").to_owned(),
            facts: Facts::parse(task),
        }
    }
}

/// The answer of `/board`.
#[derive(Clone, Debug, PartialEq)]
pub struct Board {
    pub cards: Vec<Arc<Card>>,
    /// The same cards for the tab Today.
    pub briefs: Vec<Brief>,
    /// The last thing that happened before. What comes after it, the socket tells.
    pub cursor: Option<i64>,
    /// The clock of the machine.
    pub now: Option<f64>,
}

impl Board {
    /// Reads whole cards that were asked for instead of the small ones. The page shows the same of both.
    pub fn parse_whole(mut answer: Value) -> Option<Self> {
        let mut facts = HashMap::new();
        let columns = answer["columns"].as_array_mut().into_iter().flatten();
        for task in columns.filter_map(|column| column["tasks"].as_array_mut()).flatten() {
            if let (Some(its), Some(id)) = (Facts::parse(task), task["id"].as_str()) {
                facts.insert(KanbanId::new(id.trim().to_owned()), its);
                let body: String = string(task, "body").trim().chars().take(SMALL_BODY).collect();
                task["body"] = body.into();
                task["completed_at"] = Value::Null;
            }
        }
        let mut board = Self::parse(&answer)?;
        for brief in &mut board.briefs {
            brief.facts = facts.remove(&brief.card.id);
        }
        Some(board)
    }

    /// Reads the small cards, and also the whole tasks of a Hermes that doesn't know small ones. `None` if it isn't a
    /// board.
    pub fn parse(answer: &Value) -> Option<Self> {
        let columns = answer["columns"].as_array()?;
        let mut seen = HashSet::new();
        let cards = columns.iter().flat_map(|column| {
            let name = string(column, "name");
            list(&column["tasks"]).filter_map(move |task| Some((Card::parse(task, name)?, task, name)))
        });
        let cards = cards.filter(|(card, ..)| seen.insert(card.id.clone()));
        let briefs: Vec<_> = cards.map(|(card, task, name)| Brief::new(Arc::new(card), task, name)).collect();
        Some(Self {
            cards: briefs.iter().map(|it| it.card.clone()).collect(),
            briefs,
            cursor: answer["latest_event_id"].as_i64().filter(|it| *it >= 0),
            now: answer["now"].as_f64().filter(|it| *it > 0.),
        })
    }
}

/// The boards of a machine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Boards {
    /// With what Hermes calls each, and its name for a person.
    pub list: Vec<(String, SharedString)>,
    current: String,
}

impl Boards {
    pub fn parse(answer: &Value) -> Option<Self> {
        let mut seen = HashSet::new();
        let board = |board: &Value| {
            let slug = string(board, "slug").trim().to_owned();
            let name = cut(&one_line(string(board, "name")), 60);
            let is_new = !slug.is_empty() && seen.insert(slug.clone());
            is_new.then(|| (slug.clone(), if name.is_empty() { slug } else { name }.into()))
        };
        let list = answer["boards"].as_array()?.iter().filter_map(board).collect();
        Some(Self { list, current: string(answer, "current").to_owned() })
    }

    /// The board that is shown: the chosen one as long as it is there, or else the one that Hermes uses. Without a name,
    /// Hermes takes that too.
    pub fn shown(&self, chosen: Option<&str>) -> &str {
        let find = |slug: &str| self.list.iter().find(|(it, _)| it == slug);
        let board = chosen.and_then(find).or_else(|| find(&self.current)).or_else(|| self.list.first());
        board.map_or("", |(slug, _)| slug)
    }
}

/// A card with the machine that it is on.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub machine: SharedString,
    pub card: Arc<Card>,
}

/// The cards of a column from several machines. Hermes says an order only for each machine, so the done ones, of which
/// not all are listed, take turns.
pub fn column(column: Column, machines: &[(SharedString, Vec<Arc<Card>>)]) -> Vec<Placed> {
    let of = |(machine, cards): &(SharedString, Vec<Arc<Card>>)| {
        let cards = cards.iter().filter(|card| card.column == column);
        cards.map(|card| Placed { machine: machine.clone(), card: card.clone() }).collect::<Vec<_>>()
    };
    let mut ranked: Vec<_> =
        machines.iter().flat_map(|machine| of(machine).into_iter().enumerate()).collect();
    if column == Column::Done {
        ranked.sort_by_key(|(rank, _)| *rank);
    }
    ranked.into_iter().map(|(_, card)| card).collect()
}

/// The agents that have tasks.
pub fn agents(machines: &[(SharedString, Vec<Arc<Card>>)]) -> BTreeSet<ProfileId> {
    machines.iter().flat_map(|(_, cards)| cards).filter_map(|card| card.assignee.clone()).collect()
}

/// A row of a column. Where there is no space for four columns, all are in one list, with their heads in it.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Head(Column, usize),
    Card(Placed),
    /// The column has no cards.
    Nothing(Column),
    /// So many cards of “Done” aren't listed yet.
    Older(usize),
}

/// A row of a list that keeps its place when the list changes.
pub trait Keyed: PartialEq {
    type Key<'a>: Eq + Hash
    where
        Self: 'a;

    /// What stays the same if the row says something else.
    fn key(&self) -> Self::Key<'_>;
}

#[derive(PartialEq, Eq, Hash)]
pub enum Key<'a> {
    Head(Column),
    Card(&'a str, &'a str),
    Nothing(Column),
    Older,
}

impl Keyed for Row {
    type Key<'a> = Key<'a>;

    fn key(&self) -> Key<'_> {
        match self {
            Self::Head(column, _) => Key::Head(*column),
            Self::Card(placed) => Key::Card(&placed.machine, &placed.card.id),
            Self::Nothing(column) => Key::Nothing(*column),
            Self::Older(_) => Key::Older,
        }
    }
}

/// The rows of a column, of which “Done” lists only so many.
pub fn rows(column: Column, mut cards: Vec<Placed>, listed: usize, has_head: bool) -> Vec<Row> {
    let count = cards.len();
    let older = if column == Column::Done { count.saturating_sub(listed) } else { 0 };
    cards.truncate(count - older);
    let head = has_head.then_some(Row::Head(column, count));
    let nothing = (count == 0).then_some(Row::Nothing(column));
    let older = (older > 0).then_some(Row::Older(older));
    head.into_iter().chain(nothing).chain(cards.into_iter().map(Row::Card)).chain(older).collect()
}

/// A change of a list, one after another.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Remove(usize),
    Insert(usize),
    /// The same row says something else, and can have another height.
    Change(usize),
}

/// The places in `places` that are the longest way from small to large.
fn longest_way(places: &[usize]) -> Vec<usize> {
    // For each length, where the way of this length with the smallest end has that end.
    let mut ends: Vec<usize> = Vec::new();
    let mut before = vec![None; places.len()];
    for (index, place) in places.iter().enumerate() {
        let length = ends.partition_point(|end| places[*end] < *place);
        before[index] = length.checked_sub(1).map(|it| ends[it]);
        match ends.get_mut(length) {
            Some(end) => *end = index,
            None => ends.push(index),
        }
    }
    let mut way: Vec<_> = std::iter::successors(ends.last().copied(), |index| before[*index]).collect();
    way.reverse();
    way
}

/// How the one list becomes the other, with as few rows as possible taken out, since the list keeps its place by them.
pub fn steps<R: Keyed>(old: &[R], new: &[R]) -> Vec<Step> {
    let places: HashMap<_, _> = new.iter().enumerate().map(|(index, row)| (row.key(), index)).collect();
    let both: Vec<_> =
        old.iter().enumerate().filter_map(|(index, row)| Some((index, *places.get(&row.key())?))).collect();
    let way = longest_way(&both.iter().map(|(_, place)| *place).collect::<Vec<_>>());
    let kept: Vec<_> = way.into_iter().map(|index| both[index]).collect();
    let stays: HashSet<_> = kept.iter().map(|(index, _)| *index).collect();
    let mut steps: Vec<_> =
        (0..old.len()).rev().filter(|index| !stays.contains(index)).map(Step::Remove).collect();
    let from: HashMap<_, _> = kept.into_iter().map(|(index, place)| (place, index)).collect();
    steps.extend(new.iter().enumerate().filter_map(|(place, row)| match from.get(&place) {
        None => Some(Step::Insert(place)),
        Some(index) => (old[*index] != *row).then_some(Step::Change(place)),
    }));
    steps
}

/// How many cards of “Done” are listed now. Where the user scrolled, a new one takes no other away from the end.
pub fn listed(listed: usize, before: &[Row], cards: &[Placed]) -> usize {
    let last = before.iter().rev().find_map(|row| match row {
        Row::Card(placed) => Some(placed),
        _ => None,
    });
    let is_last =
        |it: &Placed| last.is_some_and(|last| it.machine == last.machine && it.card.id == last.card.id);
    cards.iter().position(is_last).map_or(listed, |index| listed.max(index + 1))
}

/// Rows with the place to which the user has scrolled.
pub struct Rows<R = Row> {
    pub rows: Vec<R>,
    pub state: ListState,
}

impl<R> Default for Rows<R> {
    fn default() -> Self {
        // A list scrolls only as far as its rows were measured.
        Self { rows: Vec::new(), state: ListState::new(0, ListAlignment::Top, px(1000.)) }
    }
}

impl<R: Keyed> Rows<R> {
    pub fn is_scrolled(&self) -> bool {
        let top = self.state.logical_scroll_top();
        top.item_ix > 0 || top.offset_in_item > px(0.)
    }

    /// Takes over other rows. What the user looks at stays where it is.
    pub fn set(&mut self, rows: Vec<R>) {
        let steps = steps(&self.rows, &rows);
        if steps.is_empty() {
            return;
        }
        let is_at_top = !self.is_scrolled();
        for step in steps {
            match step {
                Step::Remove(index) => self.state.splice(index..index + 1, 0),
                Step::Insert(index) => self.state.splice(index..index, 1),
                Step::Change(index) => self.state.remeasure_items(index..index + 1),
            }
        }
        self.rows = rows;
        if is_at_top {
            // What is new at the top is seen there.
            self.state.scroll_to(ListOffset::default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random;
    use proptest::prelude::*;
    use serde_json::json;

    fn board(columns: Value) -> Board {
        Board::parse(&json!({"columns": columns, "latest_event_id": 7, "now": 1000})).unwrap()
    }

    fn one(column: &str, task: Value) -> Card {
        let board = board(json!([{"name": column, "tasks": [task]}]));
        Card::clone(&board.cards[0])
    }

    #[test]
    fn reads_small_cards() {
        let board = board(json!([
            {"name": "ready", "tasks": [{"id": "t_1", "title": "Water  the\nroses", "status": "ready",
                "assignee": "work", "priority": 2, "created_at": 400, "body": "All of **them**."}]},
            {"name": "running", "tasks": [{"id": "t_2", "title": "Cut the hedge", "status": "running",
                "created_at": 400, "started_at": 500, "current_run_started_at": 700, "latest_summary": "Half."}]},
            {"name": "done", "tasks": []}
        ]));
        assert_eq!((board.cursor, board.now), (Some(7), Some(1000.)));
        let roses = Card {
            id: "t_1".into(),
            title: "Water the roses".into(),
            text: "All of them.".into(),
            assignee: Some("work".into()),
            column: Column::ToDo,
            word: None,
            time: Some(Time::Made(400.)),
        };
        assert_eq!(*board.cards[0], roses);
        let hedge = &board.cards[1];
        assert_eq!(
            (hedge.column, &*hedge.text, hedge.time),
            (Column::Running, "Half.", Some(Time::Running(700.)))
        );
        assert_eq!(hedge.assignee, None);
    }

    /// An older Hermes doesn't know small cards, and sends all of each task.
    #[test]
    fn reads_whole_tasks() {
        let task = json!({"id": "t_1", "title": "Sow the grass", "status": "done", "assignee": null, "body": null,
            "result": "Sown", "latest_summary": "It is **sown**.", "created_at": 100, "started_at": 200,
            "completed_at": 940, "current_run_started_at": null, "age": {"created_age_seconds": 900},
            "warnings": null, "comment_count": 0});
        let card = one("done", task);
        assert_eq!((&*card.text, card.time), ("It is sown.", Some(Time::Done(940.))));
        assert_eq!(card.time.unwrap().text(1000.), "Done 1m ago");
    }

    #[test]
    fn a_time_is_never_guessed() {
        let time = |column: &str, task: Value| one(column, task).time;
        // Hermes doesn't say when it was blocked or done, and the first start isn't the one of this run.
        let task = json!({"id": "t_1", "title": "One", "created_at": 100, "started_at": 500});
        for column in ["blocked", "done", "running", "review"] {
            assert_eq!(time(column, task.clone()), Some(Time::Made(100.)), "{column}");
        }
        // It ran once, and is done or blocked now.
        let ran = json!({"id": "t_1", "current_run_started_at": 500, "completed_at": 600});
        assert_eq!((time("blocked", ran.clone()), time("review", ran)), (None, Some(Time::Running(500.))));
        assert_eq!(time("todo", json!({"id": "t_1", "created_at": "yesterday"})), None);
        assert_eq!(time("todo", json!({"id": "t_1", "created_at": 0})), None);
        let text = |time: Time| time.text(1000.);
        assert_eq!(text(Time::Made(1000.)), "Made just now");
        // The clocks of a machine can be a little apart.
        assert_eq!(
            (text(Time::Running(1005.)), text(Time::Running(100.))),
            ("Just started".into(), "Running 15m".into())
        );
    }

    #[test]
    fn each_state_has_a_column_and_sometimes_a_word() {
        let place = |status: &str| {
            let card = one(status, json!({"id": "t_1"}));
            (card.column, card.word.map(|it| it.to_string()).unwrap_or_default())
        };
        let states =
            ["blocked", "running", "review", "triage", "todo", "scheduled", "ready", "done"].map(place);
        let plain = |column| (column, String::new());
        let with = |column, word: &str| (column, word.to_owned());
        let all = [
            plain(Column::Blocked),
            plain(Column::Running),
            with(Column::Running, "Review"),
            with(Column::ToDo, "Triage"),
            plain(Column::ToDo),
            with(Column::ToDo, "Scheduled"),
            plain(Column::ToDo),
            plain(Column::Done),
        ];
        assert_eq!(states, all);
        // A newer Hermes can have more columns.
        assert_eq!(place("waiting_for-parts"), with(Column::ToDo, "Waiting for parts"));
        assert!(place(&"x".repeat(5000)).1.chars().count() <= MOST_WORD + 1);
        // Hermes puts a task whose state it doesn't know into another column.
        let card = one("todo", json!({"id": "t_1", "status": "on_hold"}));
        assert_eq!((card.column, card.word.as_deref()), (Column::ToDo, Some("On hold")));
    }

    #[test]
    fn what_is_missing_or_wrong_hides_nothing_else() {
        let board = board(json!([
            {"name": "todo", "tasks": [{"title": "No id"}, "text", null, {"id": "t_1"}, {"id": "t_1"}, {"id": 7}]},
            {"name": "ready"},
            null,
            {"tasks": [{"id": "t_2", "title": ["a"], "assignee": 3, "body": {"a": 1}}]},
            {"name": "archived", "tasks": [{"id": "t_3"}]}
        ]));
        let cards: Vec<_> = board.cards.iter().map(|it| (&*it.id, &*it.title, it.column)).collect();
        assert_eq!(cards, [("t_1", "t_1", Column::ToDo), ("t_2", "t_2", Column::ToDo)]);
        assert!(board.cards.iter().all(|it| it.word.is_none() && it.text.is_empty() && it.time.is_none()));
        for wrong in [json!("<html>"), json!(null), json!({"columns": {}}), json!([])] {
            assert_eq!(Board::parse(&wrong), None);
        }
        let empty = Board::parse(&json!({"columns": []})).unwrap();
        assert_eq!((empty.cards.len(), empty.cursor, empty.now), (0, None, None));
    }

    #[test]
    fn the_text_of_a_card_has_no_signs() {
        let text =
            "## Plan\n\n- [ ] Buy the **paint** at [the shop](https://example.org/a_(b)?c=d)\n* `brush.txt`";
        assert_eq!(plain(text), "Plan · Buy the paint at the shop?c=d) brush.txt");
        assert_eq!(plain("![A rose](/srv/rose.png) is *red*."), "A rose is red.");
        assert_eq!(plain(" \n\n"), "");
        // The end of a box.
        assert_eq!(plain("Ready?\n:::"), "Ready?");
        let long = plain(&"[a](b) ".repeat(100_000));
        assert!(long.chars().count() < 1000);
    }

    #[test]
    fn reads_the_boards() {
        let answer = json!({"current": "garden", "boards": [
            {"slug": "default", "name": "Default", "total": 3, "counts": {"todo": 3}},
            {"slug": "garden", "name": " "}, {"slug": "garden", "name": "Twice"}, {"name": "No slug"}, 7]});
        let boards = Boards::parse(&answer).unwrap();
        let list: Vec<_> = boards.list.iter().map(|(slug, name)| (&**slug, &**name)).collect();
        assert_eq!(list, [("default", "Default"), ("garden", "garden")]);
        assert_eq!((boards.shown(None), boards.shown(Some("default"))), ("garden", "default"));
        // It was deleted.
        assert_eq!(boards.shown(Some("house")), "garden");
        let bare = Boards::parse(&json!({"boards": []})).unwrap();
        assert_eq!(bare.shown(Some("house")), "");
        assert_eq!(Boards::parse(&json!("<html>")), None);
    }

    fn cards(names: &str, column: Column) -> Vec<Arc<Card>> {
        let card = |name: &str| {
            let card = one("todo", json!({"id": name, "title": name, "assignee": "work"}));
            Arc::new(Card { column, ..card })
        };
        names.split_whitespace().map(card).collect()
    }

    fn names(rows: &[Placed]) -> String {
        rows.iter().map(|it| format!("{}{}", it.machine, it.card.id)).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn machines_are_shown_together() {
        for (place, both) in [(Column::ToDo, "a1 a2 a3 b1 b2"), (Column::Done, "a1 b1 a2 b2 a3")] {
            let all = [("a".into(), cards("1 2 3", place)), ("b".into(), cards("1 2", place))];
            assert_eq!(names(&column(place, &all)), both);
            assert!(column(Column::Blocked, &all).is_empty());
            assert_eq!(agents(&all), BTreeSet::from(["work".into()]));
        }
    }

    fn listed(names: &str, count: usize) -> Vec<Row> {
        let all = [("m".into(), cards(names, Column::Done))];
        rows(Column::Done, column(Column::Done, &all), count, true)
    }

    #[test]
    fn done_lists_the_newest_ones() {
        assert_eq!(listed("", 2), [Row::Head(Column::Done, 0), Row::Nothing(Column::Done)]);
        assert_eq!(listed("1 2", 2).len(), 3);
        let some = listed("1 2 3 4 5", 2);
        assert_eq!((some.len(), &some[0], &some[3]), (4, &Row::Head(Column::Done, 5), &Row::Older(3)));
        let all = [("m".into(), cards("1 2 3", Column::ToDo))];
        assert_eq!(rows(Column::ToDo, column(Column::ToDo, &all), 1, false).len(), 3);
    }

    /// The list has the rows of `rows` with the heads, and the board those without.
    #[test]
    fn both_views_have_the_same_tasks() {
        let all: Vec<_> = Column::ALL
            .into_iter()
            .flat_map(|place| ["a", "b"].map(|name| (name.into(), cards("1 2 3 4 5", place))))
            .collect();
        for place in Column::ALL {
            let [list, board] = [true, false].map(|has_head| rows(place, column(place, &all), 7, has_head));
            assert_eq!(list[0], Row::Head(place, 10));
            assert_eq!(list[1..], board);
            assert_eq!(board.last() == Some(&Row::Older(3)), place == Column::Done);
        }
    }

    #[test]
    fn a_new_card_takes_none_away_from_the_end() {
        let all = |names: &str| column(Column::Done, &[("m".into(), cards(names, Column::Done))]);
        let before = listed("2 3 4 5", 3);
        assert_eq!(super::listed(3, &before, &all("2 3 4 5")), 3);
        assert_eq!(super::listed(3, &before, &all("0 1 2 3 4 5")), 5);
        // It went, so the newest ones are listed again.
        assert_eq!(super::listed(3, &before, &all("0 2 3 5")), 3);
        assert_eq!(super::listed(3, &[], &all("0 1 2 3 4 5")), 3);
    }

    #[test]
    fn a_change_moves_as_little_as_possible() {
        let steps = |old: &str, new: &str| steps(&listed(old, 99)[1..], &listed(new, 99)[1..]);
        assert_eq!(steps("1 2 3", "1 2 3"), []);
        assert_eq!(steps("1 2 3", "0 1 2 3"), [Step::Insert(0)]);
        assert_eq!(steps("1 2 3", "1 3"), [Step::Remove(1)]);
        // The one that moved goes, and not all that it passed.
        assert_eq!(steps("1 2 3 4", "2 3 4 1"), [Step::Remove(0), Step::Insert(3)]);
        assert_eq!(steps("1 2 3 4", "4 1 2 3"), [Step::Remove(3), Step::Insert(0)]);
        // The count in the head.
        assert_eq!(super::steps(&listed("1", 9), &listed("1 2", 9)), [Step::Change(0), Step::Insert(2)]);
    }

    #[test]
    fn a_list_stays_where_the_user_scrolled_to() {
        let mut rows = Rows::default();
        rows.set(listed("3 4 5 6", 99));
        assert_eq!((rows.state.item_count(), rows.rows.len()), (5, 5));
        // At the top, something new is seen.
        rows.set(listed("2 3 4 5 6", 99));
        assert_eq!(rows.state.logical_scroll_top().item_ix, 0);
        let place = ListOffset { item_ix: 3, offset_in_item: px(5.) };
        rows.state.scroll_to(place);
        rows.set(listed("1 2 3 4 5 6", 99));
        let top = rows.state.logical_scroll_top();
        assert_eq!((top.item_ix, top.offset_in_item), (4, px(5.)));
        rows.set(listed("3 4 5", 99));
        assert_eq!(rows.state.logical_scroll_top().item_ix, 2);
    }

    const MARKS: &[&str] =
        &["- [ ] ", "* ", "](", "![", "**", "# ", "| a | b |", "[a](b)", "```rust\n", "t_1", "done"];

    proptest! {
        #[test]
        fn random_text_never_panics(
            title in random::text(MARKS),
            text in random::text(MARKS),
            status in random::text(MARKS),
        ) {
            let task = json!({"id": "t_1", "title": title, "body": text, "assignee": title, "status": status});
            let board = board(json!([{"name": status, "tasks": [task]}]));
            let Some(card) = board.cards.first() else {
                prop_assert_eq!(status.trim(), "archived");
                return Ok(());
            };
            // A short title is there whole, and nothing has a second line.
            prop_assert!(title.chars().count() > MOST_TITLE || title.trim().is_empty() || *card.title == one_line(&title));
            prop_assert!(!card.title.contains('\n') && !card.text.contains('\n'));
        }

        #[test]
        fn a_cut_text_is_the_start_of_it(text in random::text(MARKS), most in 0..40_usize) {
            let short = cut(&text, most);
            prop_assert!(short.chars().count() <= most + 1);
            prop_assert!(short == text || text.starts_with(short.strip_suffix('…').unwrap()));
        }

        #[test]
        fn plain_words_stay(words in proptest::collection::vec("[.,:!?]{0,3}[a-zé日]{1,4}[.,:!?]{0,3}", 1..9)) {
            prop_assert_eq!(plain(&words.join("\n")), words.iter().take(8).cloned().collect::<Vec<_>>().join(" "));
        }

        /// The steps lead from any list to any other.
        #[test]
        fn steps_lead_to_the_new_list(
            old in proptest::collection::btree_set(0..12_u8, 0..12).prop_flat_map(|it| Just(it.into_iter().collect::<Vec<_>>()).prop_shuffle()),
            new in proptest::collection::btree_set(0..12_u8, 0..12).prop_flat_map(|it| Just(it.into_iter().collect::<Vec<_>>()).prop_shuffle()),
            listed_count in 1..12_usize,
        ) {
            let text = |it: &[u8]| it.iter().map(u8::to_string).collect::<Vec<_>>().join(" ");
            let (old, new) = (listed(&text(&old), 5), listed(&text(&new), listed_count));
            let mut rows = old.clone();
            for step in steps(&old, &new) {
                match step {
                    Step::Remove(index) => _ = rows.remove(index),
                    Step::Insert(index) => rows.insert(index, new[index].clone()),
                    Step::Change(index) => rows[index] = new[index].clone(),
                }
            }
            prop_assert_eq!(rows, new);
        }
    }
}
