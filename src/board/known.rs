//! What the app knows of the tasks of one board, for the tab Today: `src/today.rs`. The small cards come with each change
//! of the board, as for the page. What only whole cards or the details of a task have is asked for once, and here is what
//! is missing. It asks nothing itself, and knows nothing of the UI.

use super::{
    cards::{Board, Brief},
    machine::PAUSE,
};
use crate::{
    chat::kanban::Answer,
    ids::{ChatId, KanbanId},
    kanban::{
        Details,
        facts::{Facts, Link},
        is_blocked,
    },
};
use gpui::SharedString;
use std::{
    collections::HashMap,
    ops::Range,
    time::{Duration, Instant},
};

/// If more tasks than this aren't known, all whole cards come at once in place of the small ones.
const MANY: usize = 8;

/// Where the tab shows a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Needs,
    Working,
    Waiting,
    Triage,
    Done,
}

/// What the tabs Today that are in view want to know.
#[derive(Clone, Debug, PartialEq)]
pub struct Wants {
    /// What the waiting tasks wait for. They are folded at first.
    pub waiting: bool,
    /// The day of this computer.
    pub today: Range<f64>,
}

/// How a card was when Hermes was asked about its task.
#[derive(Clone, Debug, PartialEq)]
pub struct Stamp {
    status: String,
    kind: String,
    text: SharedString,
}

impl Stamp {
    fn of(brief: &Brief) -> Self {
        Self { status: brief.status.clone(), kind: brief.kind.clone(), text: brief.card.text.clone() }
    }

    fn is_of(&self, brief: &Brief) -> bool {
        self.status == brief.status && self.kind == brief.kind && self.text == brief.card.text
    }
}

/// A question about one task.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub id: KanbanId,
    stamp: Stamp,
}

struct Learned {
    stamp: Stamp,
    facts: Facts,
    /// The details, if they were asked for.
    task: Option<Box<Details>>,
    /// Something happened to the task since.
    is_outdated: bool,
    /// When the newest task was done that is listed below this one, if that is known not to make its own time wrong.
    settled: f64,
}

/// A task with what is known of it.
pub struct Found<'a> {
    pub section: Section,
    pub brief: &'a Brief,
    /// The chat that handed it out. It never changes.
    pub chat: Option<&'a ChatId>,
    /// What else belongs to how the task is now.
    pub facts: Option<&'a Facts>,
    pub task: Option<&'a Details>,
    /// Hermes still has to say more about it, and nothing went wrong so far.
    pub is_asked: bool,
}

/// What the app knows of a board, also while it isn't connected.
pub struct Known {
    pub machine: SharedString,
    /// What Hermes calls the board.
    pub slug: String,
    briefs: Vec<Brief>,
    learned: HashMap<KanbanId, Learned>,
    /// The tasks about which the last question had no answer.
    failed: HashMap<KanbanId, Instant>,
    clock: Option<(f64, Instant)>,
    /// All whole cards were there once.
    has_all: bool,
    /// How often the board was read.
    pub reads: u64,
}

impl Known {
    pub fn new(machine: SharedString, slug: String) -> Self {
        Self {
            machine,
            slug,
            briefs: Vec::new(),
            learned: HashMap::new(),
            failed: HashMap::new(),
            clock: None,
            has_all: false,
            reads: 0,
        }
    }

    /// Takes over how the board is now. Whole cards bring what the small ones leave out.
    pub fn take(&mut self, board: &Board, is_whole: bool) {
        self.briefs.clone_from(&board.briefs);
        self.clock = board.now.map(|now| (now, Instant::now()));
        self.has_all |= is_whole;
        self.reads += 1;
        let mut learned = HashMap::with_capacity(self.briefs.len());
        for brief in &self.briefs {
            let (id, stamp) = (&brief.card.id, Stamp::of(brief));
            let before = self.learned.remove(id);
            let now = match &brief.facts {
                None => before,
                Some(facts) => {
                    self.failed.remove(id);
                    let task = before.filter(|it| it.stamp == stamp).and_then(|it| it.task);
                    // The details have the whole result.
                    let link = task.as_ref().map(|it| it.facts.link.clone());
                    let link = link.unwrap_or_else(|| facts.link.clone());
                    let facts = Facts { link, ..facts.clone() };
                    Some(Learned { stamp, facts, task, is_outdated: false, settled: f64::MAX })
                }
            };
            learned.extend(now.map(|it| (id.clone(), it)));
        }
        self.learned = learned;
        self.settle();
        self.failed.retain(|id, _| self.briefs.iter().any(|it| it.card.id == *id));
    }

    /// What Hermes just said of a time is right, whatever the order is.
    fn settle(&mut self) {
        let below: Vec<_> = self.done().map(|(brief, below)| (brief.card.id.clone(), below)).collect();
        for (id, below) in below {
            if let Some(learned) = self.learned.get_mut(&id).filter(|it| it.settled == f64::MAX) {
                learned.settled = below;
            }
        }
    }

    /// Something happened to these tasks that their cards may not tell.
    pub fn heard(&mut self, tasks: &[KanbanId]) {
        for id in tasks {
            if let Some(learned) = self.learned.get_mut(id) {
                learned.is_outdated = true;
            }
        }
    }

    /// Takes the answer about a task.
    pub fn learn(&mut self, question: Question, answer: &Answer) {
        let Question { id, stamp } = question;
        match answer {
            Ok(task) => {
                self.failed.remove(&id);
                let (facts, task) = (task.facts.clone(), Some(task.clone()));
                self.learned
                    .insert(id, Learned { stamp, facts, task, is_outdated: false, settled: f64::MAX });
                self.settle();
            }
            Err(_) => _ = self.failed.insert(id, Instant::now()),
        }
    }

    /// The clock of the machine.
    pub fn now(&self) -> Option<f64> {
        self.clock.map(|(now, at)| now + at.elapsed().as_secs_f64())
    }

    pub fn card(&self, id: &KanbanId) -> Option<&Brief> {
        self.briefs.iter().find(|it| it.card.id == *id)
    }

    /// What is known of a task as it is now.
    fn current(&self, brief: &Brief) -> Option<&Learned> {
        self.learned.get(&brief.card.id).filter(|it| it.stamp.is_of(brief))
    }

    fn section(&self, brief: &Brief) -> Section {
        let times = self.current(brief).map(|it| it.facts.times);
        match is_blocked(&brief.status, &brief.kind, times) {
            Some(true) => return Section::Needs,
            // It can be a question of an agent. If Hermes doesn't say, the user has to see it.
            None if self.failed.contains_key(&brief.card.id) => return Section::Needs,
            _ => {}
        }
        match &*brief.status {
            "running" | "review" => Section::Working,
            "triage" => Section::Triage,
            "done" => Section::Done,
            _ => Section::Waiting,
        }
    }

    pub fn tasks(&self) -> impl Iterator<Item = Found<'_>> {
        self.briefs.iter().map(|brief| {
            let (id, learned) = (&brief.card.id, self.current(brief));
            let section = self.section(brief);
            let is_known = match section {
                Section::Needs => learned.is_some_and(|it| it.task.is_some()),
                _ => learned.is_some(),
            };
            Found {
                section,
                brief,
                chat: self.learned.get(id).and_then(|it| it.facts.chat.as_ref()),
                facts: learned.map(|it| &it.facts),
                task: learned.and_then(|it| it.task.as_deref()),
                is_asked: !is_known && !self.failed.contains_key(id),
            }
        })
    }

    /// Whether the first answers are still to come that the blocked tasks need.
    pub fn is_first_look(&self) -> bool {
        !self.has_all || self.tasks().any(|it| it.section == Section::Needs && it.is_asked)
    }

    /// Whether the whole cards are worth asking for now.
    pub fn wants_all(&self, wants: &Wants) -> bool {
        // Those that are blocked need their details in any case.
        let is_new = |brief: &&Brief| !self.learned.contains_key(&brief.card.id);
        !self.has_all || self.missing(wants).filter(is_new).count() > MANY
    }

    /// What Hermes is asked about next, one task after another.
    pub fn next(&self, wants: &Wants) -> Option<Question> {
        let has_failed = |it: &&Brief| self.failed.get(&it.card.id).is_some_and(|at| at.elapsed() < PAUSE);
        let mut missing: Vec<_> = self.missing(wants).filter(|it| !has_failed(it)).collect();
        // The sort keeps the order of Hermes.
        missing.sort_by_key(|brief| match self.section(brief) {
            Section::Needs => 0,
            Section::Waiting => 2,
            _ => 1,
        });
        let brief = missing.first()?;
        Some(Question { id: brief.card.id.clone(), stamp: Stamp::of(brief) })
    }

    /// When the next question without an answer is asked again.
    pub fn pause(&self) -> Option<Duration> {
        self.failed.values().map(|at| PAUSE.saturating_sub(at.elapsed())).min()
    }

    /// The tasks of which something isn't known that the tab shows.
    fn missing(&self, wants: &Wants) -> impl Iterator<Item = &Brief> {
        let done = self.done_to_ask(wants);
        self.briefs.iter().filter(move |brief| {
            let learned = self.current(brief);
            let has_task = learned.is_some_and(|it| it.task.is_some() && !it.is_outdated);
            let is_idea = brief.status == "triage" && brief.kind.is_empty();
            match self.section(brief) {
                Section::Needs => !has_task,
                Section::Done => done.contains(&&brief.card.id),
                Section::Triage if is_idea => learned.is_none(),
                Section::Waiting if wants.waiting && brief.status == "scheduled" => {
                    learned.is_none_or(|it| it.is_outdated)
                }
                Section::Waiting if wants.waiting && brief.status == "todo" && brief.has_before => !has_task,
                // Only its chat is shown, or not even that.
                _ => !self.learned.contains_key(&brief.card.id),
            }
        })
    }

    fn end(&self, brief: &Brief) -> Option<f64> {
        self.current(brief)?.facts.done_at
    }

    /// The done tasks, each with when the newest one was done that is below it.
    fn done(&self) -> impl Iterator<Item = (&Brief, f64)> {
        let mut done: Vec<_> =
            self.briefs.iter().filter(|it| it.status == "done").map(|it| (it, f64::MIN)).collect();
        let mut latest = f64::MIN;
        for (brief, below) in done.iter_mut().rev() {
            *below = latest;
            latest = self.end(brief).map_or(latest, |at| at.max(latest));
        }
        done.into_iter()
    }

    /// The done tasks that may be of today without that being known for sure. Hermes has the newest first, which also shows
    /// that one was opened and done again when nobody told the app.
    fn done_to_ask(&self, wants: &Wants) -> Vec<&KanbanId> {
        let mut ids = Vec::new();
        for (brief, below) in self.done() {
            let learned = self.current(brief).filter(|it| !it.is_outdated);
            let is_old = self.end(brief).is_some_and(|at| at < wants.today.start);
            let is_wrong =
                self.end(brief).is_some_and(|at| at < below) && learned.is_some_and(|it| it.settled < below);
            let has_link = learned.is_some_and(|it| it.facts.link != Link::Unknown);
            if is_wrong || !is_old && !has_link {
                ids.push(&brief.card.id);
            } else if is_old || self.end(brief).is_none() {
                // All that come after this one are older still.
                break;
            }
        }
        ids
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use proptest::{collection::vec, prelude::*};
    use serde_json::{Value, json};

    const DAY: f64 = 86_400.;

    pub fn wants(waiting: bool) -> Wants {
        Wants { waiting, today: DAY * 10. ..DAY * 11. }
    }

    /// A small card. Hermes leaves out what is empty.
    fn small(task: &Value) -> Value {
        let mut card = task.clone();
        for key in [
            "session_id",
            "completed_at",
            "scheduled_until",
            "block_recurrences",
            "last_failure_error",
            "result",
        ] {
            card.as_object_mut().unwrap().remove(key);
        }
        card.as_object_mut().unwrap().retain(|_, it| !it.is_null());
        card
    }

    fn answer(tasks: &[Value]) -> Value {
        let column = |task: &Value| json!({"name": task["status"], "tasks": [task]});
        json!({"columns": tasks.iter().map(column).collect::<Vec<_>>(), "now": DAY * 10.5, "latest_event_id": 3})
    }

    pub fn read(known: &mut Known, tasks: &[Value], is_whole: bool) {
        let board = match is_whole {
            true => Board::parse_whole(answer(tasks)),
            false => Board::parse(&answer(&tasks.iter().map(small).collect::<Vec<_>>())),
        };
        known.take(&board.unwrap(), is_whole);
    }

    pub fn details(task: &Value) -> Answer {
        let mut answer =
            json!({"task": task, "events": [], "links": task["links"], "link_tasks": task["link_tasks"]});
        if let Some(why) = task["why"].as_str() {
            answer["events"] = json!([{"id": 5, "kind": "blocked", "payload": {"reason": why}, "created_at": task["since"]}]);
        }
        let id = KanbanId::new(task["id"].as_str().unwrap().to_owned());
        Ok(Box::new(Details::parse(&answer, &id).unwrap()))
    }

    /// Asks as long as something is missing, and returns what it asked about.
    pub fn ask(known: &mut Known, tasks: &[Value], wants: &Wants) -> Vec<String> {
        let mut asked = Vec::new();
        while let Some(question) = known.next(wants) {
            let id = question.id.to_string();
            let task = tasks.iter().find(|it| it["id"] == *id).unwrap();
            known.learn(question, &details(task));
            asked.push(id);
            assert!(asked.len() < 40, "asks over and over: {:?}", &asked[30..]);
        }
        asked
    }

    pub fn known() -> Known {
        Known::new("home".into(), "garden".into())
    }

    fn task(id: &str, status: &str) -> Value {
        json!({"id": id, "title": id, "status": status, "created_at": 50, "session_id": "chat-a"})
    }

    fn with(mut task: Value, more: Value) -> Value {
        task.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        task
    }

    fn section(known: &Known, id: &str) -> Section {
        known.tasks().find(|it| &*it.brief.card.id == id).unwrap().section
    }

    #[test]
    fn asks_once_for_all_and_then_only_for_what_is_new() {
        let mut known = known();
        assert!(known.wants_all(&wants(false)));
        let mut tasks = vec![
            task("t_1", "running"),
            with(task("t_2", "blocked"), json!({"block_kind": "needs_input", "why": "Which green?"})),
            with(task("t_3", "done"), json!({"completed_at": DAY * 10.1})),
            with(task("t_4", "done"), json!({"completed_at": DAY * 9.9})),
            task("t_5", "todo"),
        ];
        read(&mut known, &tasks, true);
        assert!(!known.wants_all(&wants(false)));
        // Only the details have the reason.
        assert_eq!(ask(&mut known, &tasks, &wants(false)), ["t_2"]);
        read(&mut known, &tasks, false);
        assert!(known.next(&wants(false)).is_none());
        // One is done, and one is new.
        tasks[0] = with(task("t_1", "done"), json!({"completed_at": DAY * 10.4}));
        tasks.swap(0, 2);
        tasks.swap(0, 2);
        tasks.push(with(task("t_6", "ready"), json!({"session_id": "chat-b"})));
        read(&mut known, &tasks, false);
        assert!(!known.wants_all(&wants(false)));
        assert_eq!(ask(&mut known, &tasks, &wants(false)), ["t_1", "t_6"]);
        let chats: Vec<_> = known.tasks().map(|it| it.chat.unwrap().to_string()).collect();
        assert_eq!(chats, ["chat-a", "chat-a", "chat-a", "chat-a", "chat-a", "chat-b"]);
    }

    #[test]
    fn many_new_tasks_come_at_once() {
        let mut known = known();
        read(&mut known, &[], true);
        let mut tasks: Vec<_> = (0..MANY).map(|it| task(&format!("t_{it}"), "ready")).collect();
        read(&mut known, &tasks, false);
        assert!(!known.wants_all(&wants(false)));
        tasks.push(task("t_x", "running"));
        read(&mut known, &tasks, false);
        assert!(known.wants_all(&wants(false)));
        read(&mut known, &tasks, true);
        assert!(!known.wants_all(&wants(false)) && known.next(&wants(false)).is_none());
    }

    /// Nobody waits for the chat of a task that was done long ago.
    #[test]
    fn old_tasks_are_not_asked_about() {
        let mut known = known();
        let done = |id: &str, day: f64| with(task(id, "done"), json!({"completed_at": DAY * day}));
        read(&mut known, &[done("t_1", 10.1), done("t_2", 9.5)], true);
        let tasks =
            [done("t_0", 10.2), done("t_1", 10.1), done("t_2", 9.5), done("t_3", 9.4), done("t_4", 9.3)];
        read(&mut known, &tasks, false);
        assert_eq!(ask(&mut known, &tasks, &wants(false)), ["t_0"]);
        // On the next day, none is of today.
        let tomorrow = Wants { waiting: false, today: DAY * 11. ..DAY * 12. };
        assert!(known.next(&tomorrow).is_none());
    }

    /// The tab wasn't in view while this one was opened again and done again.
    #[test]
    fn the_order_shows_that_a_time_is_old() {
        let mut known = known();
        let done = |id: &str, day: f64| with(task(id, "done"), json!({"completed_at": DAY * day}));
        read(&mut known, &[done("t_1", 10.2), done("t_2", 10.1), done("t_3", 9.)], true);
        let tasks = [done("t_3", 10.3), done("t_1", 10.2), done("t_2", 10.1)];
        read(&mut known, &tasks, false);
        assert_eq!(ask(&mut known, &tasks, &wants(false)), ["t_3"]);
    }

    #[test]
    fn a_reason_is_asked_for_once_for_each_block() {
        let mut known = known();
        let blocked = |why: &str| {
            with(
                task("t_1", "blocked"),
                json!({"block_kind": "needs_input", "why": why, "latest_summary": why}),
            )
        };
        let why = |known: &Known| known.tasks().next().unwrap().task.map(|it| it.why.clone());
        read(&mut known, &[blocked("One")], true);
        assert_eq!(why(&known), None);
        assert_eq!(ask(&mut known, &[blocked("One")], &wants(false)), ["t_1"]);
        for _ in 0..3 {
            read(&mut known, &[blocked("One")], false);
            assert!(known.next(&wants(false)).is_none());
        }
        // It was answered and blocked again between two looks at the board.
        read(&mut known, &[blocked("Two")], false);
        assert_eq!(why(&known), None, "this was the answer to another question");
        assert_eq!(ask(&mut known, &[blocked("Two")], &wants(false)), ["t_1"]);
        // The card is the same, but the socket said that it happened.
        known.heard(&["t_1".into(), "t_9".into()]);
        assert_eq!(why(&known).as_deref(), Some("Two"), "nothing flickers meanwhile");
        assert_eq!(ask(&mut known, &[blocked("Two")], &wants(false)), ["t_1"]);
    }

    /// Hermes puts a task that is blocked for the same reason again into triage.
    #[test]
    fn what_was_blocked_twice_needs_the_user() {
        let mut known = known();
        let tasks = [
            with(task("t_1", "triage"), json!({"block_kind": "capability", "block_recurrences": 2})),
            with(task("t_2", "triage"), json!({"block_recurrences": 2})),
            with(task("t_3", "triage"), json!({"block_recurrences": 0})),
            with(task("t_4", "triage"), json!({"block_kind": "dependency", "block_recurrences": 1})),
        ];
        read(&mut known, &[], true);
        read(&mut known, &tasks, false);
        // A small card without a kind doesn't tell the two apart.
        assert_eq!(known.next(&wants(false)).unwrap().id, "t_1".into());
        ask(&mut known, &tasks, &wants(false));
        let sections = ["t_1", "t_2", "t_3", "t_4"].map(|id| section(&known, id));
        assert_eq!(sections, [Section::Needs, Section::Needs, Section::Triage, Section::Triage]);
        // An idea that somebody moved there is asked about, since it can have been blocked meanwhile.
        read(&mut known, &[task("t_3", "ready")], false);
        read(&mut known, &tasks[2..3], false);
        assert!(known.next(&wants(false)).is_none(), "it is as it was");
    }

    #[test]
    fn a_question_without_an_answer_waits_and_hides_nothing() {
        let mut known = known();
        read(&mut known, &[], true);
        let tasks = [task("t_1", "triage"), task("t_2", "blocked")];
        read(&mut known, &tasks, false);
        for _ in 0..2 {
            let question = known.next(&wants(false)).unwrap();
            known.learn(question, &Err("It broke".into()));
        }
        assert!(known.next(&wants(false)).is_none() && known.pause().is_some());
        // It may be the second question of an agent.
        assert_eq!([section(&known, "t_1"), section(&known, "t_2")], [Section::Needs, Section::Needs]);
        assert!(known.tasks().all(|it| !it.is_asked));
        read(&mut known, &tasks, true);
        assert_eq!(section(&known, "t_1"), Section::Triage);
    }

    #[test]
    fn what_a_task_waits_for_is_asked_only_if_it_is_shown() {
        let mut known = known();
        let after = json!({"link_counts": {"parents": 1, "children": 0}, "links": {"parents": ["t_0"]},
            "link_tasks": [{"id": "t_0", "title": "Dig", "status": "running"}]});
        let tasks = [with(task("t_1", "todo"), after), task("t_2", "todo"), task("t_3", "ready")];
        read(&mut known, &tasks, true);
        assert!(known.next(&wants(false)).is_none());
        assert_eq!(ask(&mut known, &tasks, &wants(true)), ["t_1"]);
        assert_eq!(known.tasks().next().unwrap().task.unwrap().before[0].title, "Dig");
        known.heard(&["t_1".into()]);
        assert!(known.next(&wants(false)).is_none());
        assert_eq!(known.next(&wants(true)).unwrap().id, "t_1".into());
    }

    /// Hermes cuts the result on a card, and the address in it can be behind that.
    #[test]
    fn a_cut_result_is_read_once() {
        let mut known = known();
        let long = "x".repeat(200);
        let card = with(task("t_1", "done"), json!({"completed_at": DAY * 10.2, "latest_summary": long}));
        let whole = with(card.clone(), json!({"latest_summary": format!("{long} https://a.example")}));
        read(&mut known, std::slice::from_ref(&card), true);
        assert_eq!(ask(&mut known, &[whole], &wants(false)), ["t_1"]);
        read(&mut known, &[card], true);
        let link = known.tasks().next().unwrap().facts.unwrap().link.clone();
        assert_eq!(link, Link::To("https://a.example/".into()));
        assert!(known.next(&wants(false)).is_none());
    }

    fn any_task() -> impl Strategy<Value = (u8, Value)> {
        let status = prop::sample::select(vec![
            "blocked",
            "triage",
            "running",
            "review",
            "todo",
            "ready",
            "scheduled",
            "done",
            "on_hold",
            "",
        ]);
        let kind = prop::sample::select(vec![
            None,
            Some("needs_input"),
            Some("capability"),
            Some("dependency"),
            Some("new"),
        ]);
        let more = (0..4_i64, 0..12_u8, any::<bool>());
        (0..12_u8, status, kind, more).prop_map(|(id, status, kind, (times, day, has_chat))| {
            let task = json!({"id": format!("t_{id}"), "title": "A", "status": status, "block_kind": kind,
                "block_recurrences": times, "completed_at": (status == "done").then_some(DAY * f64::from(day)),
                "session_id": has_chat.then_some("chat-a")});
            (id, task)
        })
    }

    proptest! {
        /// However the board goes on, each task is in one section, and all that wait for the user are in the first.
        #[test]
        fn no_blocked_task_is_ever_missing(boards in vec((vec(any_task(), 0..12), any::<bool>(), any::<bool>()), 1..6)) {
            let mut known = known();
            for (tasks, is_whole, fails) in boards {
                let mut seen = std::collections::HashSet::new();
                let tasks: Vec<_> = tasks.into_iter().filter(|(id, _)| seen.insert(*id)).map(|it| it.1).collect();
                read(&mut known, &tasks, is_whole);
                if fails {
                    if let Some(question) = known.next(&wants(true)) {
                        known.learn(question, &Err("It broke".into()));
                    }
                } else {
                    known.failed.clear();
                    ask(&mut known, &tasks, &wants(true));
                }
                prop_assert_eq!(known.tasks().count(), tasks.len());
                for (found, task) in known.tasks().zip(&tasks) {
                    let (status, kind) = (task["status"].as_str().unwrap(), task["block_kind"].as_str());
                    let waits = match (status, kind) {
                        ("blocked", _) => true,
                        ("triage", None) => task["block_recurrences"].as_i64().unwrap() > 0,
                        ("triage", kind) => kind != Some("dependency"),
                        _ => false,
                    };
                    if waits {
                        // Until Hermes says it, one without a kind counts as open.
                        prop_assert!(found.section == Section::Needs || fails && found.is_asked, "{}", task);
                    } else if found.section == Section::Needs {
                        prop_assert!(fails && status == "triage", "{}", task);
                    }
                }
            }
        }
    }
}
