//! What the tab Today lists: each task in one of its sections, and the rows of these. It knows nothing of the UI or of the
//! connection.

use super::text::{first_sentence, kind, reason, waits_for};
use crate::{
    board::{
        Card, Keyed,
        known::{Found, Known, Section},
    },
    ids::{ChatId, KanbanId, ProfileId},
    kanban::facts::Link,
};
use gpui::SharedString;
use jiff::{Timestamp, tz::TimeZone};
use std::{collections::BTreeSet, ops::Range, sync::Arc};

impl Section {
    /// In the order of the tab.
    pub const ALL: [Self; 5] = [Self::Needs, Self::Working, Self::Waiting, Self::Triage, Self::Done];

    pub fn label(self) -> &'static str {
        match self {
            Self::Needs => "Needs you",
            Self::Working => "Working",
            Self::Waiting => "Waiting",
            Self::Triage => "Triage",
            Self::Done => "Done today",
        }
    }

    /// What is there without a task.
    pub fn nothing(self) -> &'static str {
        match self {
            Self::Needs => "Nothing waits for you",
            Self::Working => "No agent works on a task",
            Self::Waiting | Self::Triage => "No task waits",
            Self::Done => "Nothing was done yet",
        }
    }

    /// Whether it is closed at first.
    pub fn is_folded(self) -> bool {
        matches!(self, Self::Waiting | Self::Triage)
    }
}

/// Where a task is. Two boards can have the same ids.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub machine: SharedString,
    pub board: String,
    pub id: KanbanId,
}

/// What a box or a line says of a task.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub key: Key,
    pub card: Arc<Card>,
    /// What the task belongs to.
    pub tenant: Option<SharedString>,
    /// The machine and the board, if there are several.
    pub place: Option<SharedString>,
    /// Since when it is like this, or when it was done, by the clock of its machine.
    pub time: Option<f64>,
    /// Why it is blocked, or what it waits for.
    pub words: SharedString,
    /// The reason of the agent, or its result.
    pub text: SharedString,
    pub link: Option<SharedString>,
    /// The reason is still to come.
    pub is_asked: bool,
}

/// A board with what the tab has to know besides its tasks.
pub struct Source<'a> {
    pub known: &'a Known,
    pub place: Option<SharedString>,
    /// The profiles that the user doesn't want to see.
    pub hidden: &'a [ProfileId],
}

/// The chat that a tab shows the tasks of.
#[derive(Clone, Copy)]
pub struct Of<'a> {
    pub machine: &'a SharedString,
    pub ids: &'a BTreeSet<ChatId>,
}

/// The time of this computer.
pub struct Clock {
    pub now: Timestamp,
    pub today: Range<f64>,
    pub zone: TimeZone,
}

/// The tasks of each section, in the order of `Section::ALL`. Only what needs the user isn't for one chat, and is never left
/// out: nothing that is blocked goes on by itself.
pub fn sections(sources: &[Source], of: Option<Of>, clock: &Clock) -> [Vec<Arc<Item>>; 5] {
    let mut sections: [Vec<Arc<Item>>; 5] = Default::default();
    for source in sources {
        let machine = &source.known.machine;
        for found in source.known.tasks() {
            let is_hidden =
                || found.brief.card.assignee.as_ref().is_some_and(|it| source.hidden.contains(it));
            let is_of_chat =
                |of: Of| of.machine == machine && found.chat.is_some_and(|chat| of.ids.contains(chat));
            let is_shown = found.section == Section::Needs || !is_hidden() && of.is_none_or(is_of_chat);
            let Some(item) = is_shown.then(|| item(source, &found, clock)).flatten() else { continue };
            if let Some(section) = Section::ALL.iter().position(|it| *it == found.section)
                && let Some(items) = sections.get_mut(section)
            {
                items.push(Arc::new(item));
            }
        }
    }
    let [needs, .., done] = &mut sections;
    // The sorts keep the order of Hermes where two are the same.
    let since = |item: &Arc<Item>| item.time.unwrap_or(f64::MAX);
    needs.sort_by(|a, b| since(a).total_cmp(&since(b)));
    done.sort_by(|a, b| since(b).total_cmp(&since(a)));
    sections
}

/// `None` for what was done on another day, or nobody knows when.
fn item(source: &Source, found: &Found, clock: &Clock) -> Option<Item> {
    let Found { brief, section, .. } = found;
    let known = source.known;
    let mut item = Item {
        key: Key { machine: known.machine.clone(), board: known.slug.clone(), id: brief.card.id.clone() },
        card: brief.card.clone(),
        tenant: brief.tenant.clone(),
        place: source.place.clone(),
        time: None,
        words: SharedString::default(),
        text: SharedString::default(),
        link: None,
        is_asked: false,
    };
    match section {
        Section::Needs => {
            item.time = found.task.and_then(|task| task.since);
            (item.words, item.text) = (kind(found).into(), reason(found).into());
            item.is_asked = found.is_asked;
        }
        Section::Working => item.time = brief.runs_since,
        Section::Waiting => {
            let title_of_open = |id: &KanbanId| {
                let before = known.card(id)?;
                Some((before.status != "done").then(|| before.card.title.to_string()))
            };
            let words = waits_for(found, title_of_open, clock.now, &clock.zone);
            item.words = words.unwrap_or_default().into();
        }
        Section::Triage => item.time = brief.made_at,
        Section::Done => {
            let facts = found.facts?;
            item.time = Some(facts.done_at.filter(|at| clock.today.contains(at))?);
            item.text = first_sentence(&brief.result).into();
            item.link = if let Link::To(url) = &facts.link { Some(url.clone()) } else { None };
        }
    }
    Some(item)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// With the count of its tasks, and whether it is open if it can be folded.
    Head(Section, usize, Option<bool>),
    Nothing(Section),
    Item(Section, Arc<Item>),
    /// Where a box was above the one in which the user writes, as high as that, in pixels.
    Gap(Key, f32),
}

#[derive(PartialEq, Eq, Hash)]
pub enum RowKey<'a> {
    Head(Section),
    Nothing(Section),
    Item(&'a Key),
    Gap(&'a Key),
}

impl Keyed for Row {
    type Key<'a> = RowKey<'a>;

    fn key(&self) -> RowKey<'_> {
        match self {
            Self::Head(section, ..) => RowKey::Head(*section),
            Self::Nothing(section) => RowKey::Nothing(*section),
            Self::Item(_, item) => RowKey::Item(&item.key),
            Self::Gap(key, _) => RowKey::Gap(key),
        }
    }
}

/// The rows of all sections below each other.
pub fn rows(sections: [Vec<Arc<Item>>; 5], is_open: impl Fn(Section) -> bool) -> Vec<Row> {
    let mut rows = Vec::new();
    for (section, items) in Section::ALL.into_iter().zip(sections) {
        let is_empty = items.is_empty();
        if is_empty && section == Section::Triage {
            continue;
        }
        let is_open = !section.is_folded() || is_open(section);
        // There is nothing to unfold without a task.
        let fold = (section.is_folded() && !is_empty).then_some(is_open);
        rows.push(Row::Head(section, items.len(), fold));
        if is_empty {
            rows.push(Row::Nothing(section));
        } else if is_open {
            rows.extend(items.into_iter().map(|item| Row::Item(section, item)));
        }
    }
    rows
}

/// Lets boxes stay for a while that don't need the user any more. They are in no other section meanwhile.
pub fn with_kept(mut sections: [Vec<Arc<Item>>; 5], kept: Vec<Arc<Item>>) -> [Vec<Arc<Item>>; 5] {
    for item in kept {
        sections.iter_mut().for_each(|items| items.retain(|it| it.key != item.key));
        let [needs, ..] = &mut sections;
        let since = |item: &Item| item.time.unwrap_or(f64::MAX);
        let place = needs.iter().position(|it| since(it) > since(&item)).unwrap_or(needs.len());
        needs.insert(place, item);
    }
    sections
}

/// Where boxes are gone above the one at `place`, in which the user writes, leaves gaps as high as they were. So that one
/// stays where it is. Without a `height`, a box wasn't in view.
pub fn with_gaps(
    old: &[Row],
    mut new: Vec<Row>,
    place: usize,
    height: impl Fn(usize) -> Option<f32>,
) -> Vec<Row> {
    let Some(written) = old.get(place) else { return new };
    for (index, row) in old.iter().enumerate().take(place) {
        let gap = match row {
            Row::Item(_, item) => height(index).map(|height| Row::Gap(item.key.clone(), height)),
            Row::Gap(..) => Some(row.clone()),
            Row::Head(..) | Row::Nothing(_) => None,
        };
        let Some(gap) = gap else { continue };
        let Some(end) = new.iter().position(|it| it.key() == written.key()) else { return new };
        let key = if let Row::Gap(key, _) = &gap { Some(key) } else { None };
        let is_it = |it: &Row| matches!(it, Row::Item(_, item) if Some(&item.key) == key);
        if new.iter().take(end).any(is_it) {
            continue;
        }
        // After the row that was before it, or else right above the one that has to stay.
        let before = old.get(..index).unwrap_or_default().iter().rev();
        let after = before.into_iter().find_map(|row| {
            let is_it = |it: &Row| match (it, row) {
                (Row::Gap(a, _), Row::Item(_, b)) => *a == b.key,
                _ => it.key() == row.key(),
            };
            new.iter().take(end).position(is_it)
        });
        new.insert(after.map_or(end, |it| it + 1), gap);
    }
    new
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::known::tests::{ask, known, read, wants};
    use proptest::{collection::vec, prelude::*};
    use serde_json::{Value, json};

    const DAY: f64 = 86_400.;

    fn clock() -> Clock {
        let now = Timestamp::from_second((DAY * 10.5) as i64).unwrap();
        Clock { now, today: wants(false).today, zone: TimeZone::UTC }
    }

    fn board(tasks: &[Value]) -> Known {
        let mut known = known();
        read(&mut known, tasks, true);
        ask(&mut known, tasks, &wants(true));
        known
    }

    fn shown(known: &[&Known], ids: Option<&[&str]>) -> [Vec<String>; 5] {
        let sources: Vec<_> = known.iter().map(|known| Source { known, place: None, hidden: &[] }).collect();
        let ids: Option<BTreeSet<_>> = ids.map(|ids| ids.iter().map(|id| ChatId::from(*id)).collect());
        let machine = SharedString::from("home");
        let of = ids.as_ref().map(|ids| Of { machine: &machine, ids });
        sections(&sources, of, &clock()).map(|items| items.iter().map(|it| it.key.id.to_string()).collect())
    }

    fn all(known: &Known) -> [Vec<Arc<Item>>; 5] {
        sections(&[Source { known, place: None, hidden: &[] }], None, &clock())
    }

    fn task(id: &str, status: &str, more: Value) -> Value {
        let mut task =
            json!({"id": id, "title": id, "status": status, "created_at": 50, "session_id": "chat-a"});
        task.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        task
    }

    #[test]
    fn each_state_has_its_section() {
        let known = board(&[
            task("blocked", "blocked", json!({})),
            task("again", "triage", json!({"block_kind": "capability"})),
            task("running", "running", json!({"current_run_started_at": 700})),
            task("review", "review", json!({})),
            task("scheduled", "scheduled", json!({})),
            task("todo", "todo", json!({})),
            task("ready", "ready", json!({})),
            task("new", "on_hold", json!({})),
            task("idea", "triage", json!({})),
            task("done", "done", json!({"completed_at": DAY * 10.2})),
            task("archived", "archived", json!({})),
        ]);
        let expected: [&[&str]; 5] = [
            &["blocked", "again"],
            &["running", "review"],
            &["scheduled", "todo", "ready", "new"],
            &["idea"],
            &["done"],
        ];
        assert_eq!(
            shown(&[&known], None).each_ref().map(|ids| ids.iter().map(|it| &**it).collect::<Vec<_>>()),
            expected
        );
        let [_, working, _, triage, _] = all(&known);
        assert_eq!((working[0].time, working[1].time, triage[0].time), (Some(700.), None, Some(50.)));
    }

    #[test]
    fn each_kind_has_its_words() {
        let blocked = |id: &str, kind: Value, why: &str| {
            task(id, "blocked", json!({"block_kind": kind, "why": why, "since": 60}))
        };
        let mut failed = blocked("t_6", json!("needs_input"), "");
        failed["last_failure_error"] = "The **worker** broke".into();
        failed.as_object_mut().unwrap().remove("why");
        let known = board(&[
            blocked("t_1", json!("needs_input"), "Which **green**?\n\n- Light\n- Dark"),
            blocked("t_2", json!("capability"), "No `key`"),
            blocked("t_3", json!("transient"), ""),
            blocked("t_4", json!("something new"), " \n# \n"),
            blocked("t_5", Value::Null, "See [the page](https://a.example)"),
            failed,
        ]);
        let [needs, ..] = all(&known);
        let words: Vec<_> = needs.iter().map(|it| (&*it.words, &*it.text, it.time)).collect();
        let since = Some(60.);
        assert_eq!(
            words[1..],
            [
                ("Can't do this itself", "No key", since),
                ("Temporary problem", "", since),
                ("Blocked", &*needs[3].text, since),
                ("Blocked", "See the page", since),
                // Hermes gave up, and nobody asks anything.
                ("Blocked", "The worker broke", None),
            ]
        );
        assert_eq!(words[0].0, "Waits for your answer");
        assert!(words[0].1.starts_with("Which green?"), "{}", words[0].1);
    }

    #[test]
    fn only_what_needs_the_user_is_of_all_chats() {
        let tasks = ["blocked", "running", "ready", "triage", "done"].map(|status| {
            let of = |chat: Value| {
                let id = format!("{status}-{}", chat.as_str().unwrap_or("none"));
                task(&id, status, json!({"session_id": chat, "completed_at": DAY * 10.1}))
            };
            [of(json!("chat-a")), of(json!("chat-b")), of(json!("chat-c")), of(Value::Null)]
        });
        let known = board(tasks.as_flattened());
        let count = |ids: Option<&[&str]>| shown(&[&known], ids).map(|it| it.len());
        assert_eq!(count(None), [4; 5]);
        // The same chat under its older ids.
        assert_eq!(count(Some(&["chat-a"])), [4, 1, 1, 1, 1]);
        assert_eq!(count(Some(&["chat-a", "chat-c", "chat-x"])), [4, 2, 2, 2, 2]);
        assert_eq!(count(Some(&[])), [4, 0, 0, 0, 0]);
        // A chat of another machine can have the same id.
        let mut other = board(tasks.as_flattened());
        other.machine = "server".into();
        assert_eq!(shown(&[&known, &other], Some(&["chat-a"])).map(|it| it.len()), [8, 1, 1, 1, 1]);
    }

    /// The user hides a profile so that it is out of the way, but nothing else says that it needs an answer.
    #[test]
    fn a_hidden_profile_shows_only_what_needs_the_user() {
        let tasks = ["blocked", "running", "ready"].map(|it| task(it, it, json!({"assignee": "secret"})));
        let known = board(&tasks);
        let source = Source { known: &known, place: None, hidden: &["secret".into()] };
        assert_eq!(sections(&[source], None, &clock()).map(|it| it.len()), [1, 0, 0, 0, 0]);
    }

    #[test]
    fn the_longest_wait_and_the_newest_result_come_first() {
        let blocked = |id: &str, since: Value| task(id, "blocked", json!({"why": "x", "since": since}));
        let done = |id: &str, day: f64| task(id, "done", json!({"completed_at": DAY * day}));
        let one = board(&[
            blocked("t_1", json!(300)),
            blocked("t_2", Value::Null),
            done("t_3", 10.3),
            done("t_4", 10.1),
        ]);
        let other = board(&[blocked("t_5", json!(200)), blocked("t_6", json!(400)), done("t_7", 10.2)]);
        let [needs, .., done] = shown(&[&one, &other], None);
        assert_eq!(
            (needs, done),
            (
                ["t_5", "t_1", "t_6", "t_2"].map(str::to_owned).to_vec(),
                ["t_3", "t_7", "t_4"].map(str::to_owned).to_vec(),
            )
        );
    }

    #[test]
    fn done_today_goes_by_the_day_of_this_computer() {
        let done = |id: &str, at: Value| {
            task(id, "done", json!({"completed_at": at, "latest_summary": "**Sown.** More"}))
        };
        let known = board(&[
            done("tomorrow", json!(DAY * 11.)),
            done("last", json!(DAY * 11. - 1.)),
            done("first", json!(DAY * 10.)),
            done("yesterday", json!(DAY * 10. - 1.)),
            done("unknown", Value::Null),
        ]);
        let [.., done] = all(&known);
        assert_eq!(done.iter().map(|it| &*it.key.id).collect::<Vec<_>>(), ["last", "first"]);
        assert_eq!(&*done[0].text, "Sown.");
        // At midnight, without a word of Hermes.
        let clock = Clock { today: DAY * 11. ..DAY * 12., ..clock() };
        let [.., done] = sections(&[Source { known: &known, place: None, hidden: &[] }], None, &clock);
        assert_eq!(done.iter().map(|it| &*it.key.id).collect::<Vec<_>>(), ["tomorrow"]);
    }

    #[test]
    fn says_what_a_task_waits_for_only_if_it_is_known() {
        let after = |id: &str, parents: Value, tasks: Value| {
            task(
                id,
                "todo",
                json!({"link_counts": {"parents": 1}, "links": {"parents": parents}, "link_tasks": tasks}),
            )
        };
        let known = board(&[
            task("dug", "done", json!({"completed_at": 5})),
            task("rake", "running", json!({"title": "Rake it"})),
            // What the board says counts, and not what the details said before.
            after(
                "t_1",
                json!(["dug", "rake"]),
                json!([{"id": "dug", "title": "Dig", "status": "running"},
                {"id": "rake", "title": "Old name", "status": "ready"}]),
            ),
            after("t_2", json!(["gone"]), json!([{"id": "gone", "title": "Buy seed", "status": "ready"}])),
            after("t_3", json!(["dug"]), json!([{"id": "dug", "title": "Dig", "status": "running"}])),
            after("t_4", json!(["lost"]), json!([])),
            task("t_5", "scheduled", json!({"scheduled_until": DAY * 10.5 + 7200.})),
            task("t_6", "scheduled", json!({"scheduled_until": 7})),
            task("t_7", "ready", json!({})),
            task("t_8", "on_hold", json!({})),
        ]);
        let [_, _, waiting, ..] = all(&known);
        let words: Vec<_> = waiting.iter().map(|it| &*it.words).collect();
        assert_eq!(
            words,
            ["After “Rake it”", "After “Buy seed”", "", "", "Until 14:00", "", "Starts soon", "On hold"]
        );
    }

    #[test]
    fn an_empty_section_is_one_line_and_triage_is_not_there() {
        let none = rows(Default::default(), |_| true);
        let of = |section| [Row::Head(section, 0, None), Row::Nothing(section)];
        let sections = [Section::Needs, Section::Working, Section::Waiting, Section::Done];
        assert_eq!(none, sections.map(of).as_flattened());
        let known = board(&[task("t_1", "ready", json!({})), task("t_2", "triage", json!({}))]);
        let heads = |is_open: fn(Section) -> bool| {
            let rows = rows(all(&known), is_open);
            rows.iter().filter(|it| matches!(it, Row::Item(..))).count()
        };
        assert_eq!((heads(|_| false), heads(|it| it == Section::Waiting), heads(|_| true)), (0, 1, 2));
    }

    #[test]
    fn a_gap_keeps_the_place_of_what_is_below_it() {
        let blocked = |ids: &[&str]| {
            let tasks: Vec<_> =
                ids.iter().map(|id| task(id, "blocked", json!({"why": "x", "since": 60}))).collect();
            rows(all(&board(&tasks)), |_| false)
        };
        let old = blocked(&["t_1", "t_2", "t_3", "t_4"]);
        let place = |rows: &[Row], id: &str| {
            rows.iter().position(|it| matches!(it, Row::Item(_, item) if &*item.key.id == id)).unwrap()
        };
        // The user writes in the last one, and two above it are answered elsewhere.
        let height = |index: usize| Some(index as f32 * 10.);
        let new = with_gaps(&old, blocked(&["t_1", "t_4"]), place(&old, "t_4"), height);
        assert_eq!(place(&new, "t_4"), place(&old, "t_4"));
        assert!(matches!((&new[2], &new[3]), (Row::Gap(_, 20.), Row::Gap(_, 30.))));
        // The board is read again, and then one of them is blocked again.
        let after = with_gaps(&new, blocked(&["t_1", "t_4"]), place(&new, "t_4"), height);
        assert_eq!(after, new);
        let back = with_gaps(&new, blocked(&["t_1", "t_2", "t_4"]), place(&new, "t_4"), height);
        assert_eq!(place(&back, "t_4"), place(&old, "t_4"));
        assert_eq!(back.iter().filter(|it| matches!(it, Row::Gap(..))).count(), 1);
        // The first one goes, one that isn't in view, and the one in which the user writes.
        let first = with_gaps(&old, blocked(&["t_2", "t_3", "t_4"]), place(&old, "t_4"), height);
        assert_eq!(place(&first, "t_2"), place(&old, "t_2"));
        let unseen = with_gaps(&old, blocked(&["t_2", "t_4"]), place(&old, "t_4"), |_| None);
        assert!(!unseen.iter().any(|it| matches!(it, Row::Gap(..))));
        let gone = with_gaps(&old, blocked(&["t_1"]), place(&old, "t_4"), height);
        assert_eq!(gone, blocked(&["t_1"]));
    }

    #[test]
    fn a_box_that_was_answered_stays_for_a_while_in_its_place() {
        let blocked = |id: &str, since: i64| task(id, "blocked", json!({"why": "x", "since": since}));
        let before = all(&board(&[blocked("t_1", 100), blocked("t_2", 200), blocked("t_3", 300)]));
        let item = before[0][1].clone();
        let after = all(&board(&[blocked("t_1", 100), task("t_2", "ready", json!({})), blocked("t_3", 300)]));
        assert_eq!(after.each_ref().map(Vec::len), [2, 0, 1, 0, 0]);
        let kept = with_kept(after, vec![item]);
        assert_eq!(kept.each_ref().map(Vec::len), [3, 0, 0, 0, 0]);
        assert_eq!(kept[0].iter().map(|it| &*it.key.id).collect::<Vec<_>>(), ["t_1", "t_2", "t_3"]);
    }

    proptest! {
        /// Whatever is on a board, the tab never leaves out a task that waits for the user, also not for one chat.
        #[test]
        fn what_is_blocked_is_always_listed(
            tasks in vec((0..5_usize, 0..4_i64, 0..4_usize, any::<bool>(), any::<bool>()), 0..20),
            folds in any::<bool>(),
        ) {
            let tasks: Vec<_> = tasks.into_iter().enumerate().map(|(id, (status, times, kind, has_chat, is_hidden))| {
                let status = ["blocked", "triage", "ready", "done", "running"][status];
                let kind = [None, Some("needs_input"), Some("dependency"), Some("odd")][kind];
                task(&format!("t_{id}"), status, json!({"block_kind": kind, "block_recurrences": times,
                    "session_id": has_chat.then_some("chat-a"), "assignee": is_hidden.then_some("secret")}))
            }).collect();
            let known = board(&tasks);
            let source = Source { known: &known, place: None, hidden: &["secret".into()] };
            let (machine, ids) = ("home".into(), BTreeSet::new());
            let rows = rows(sections(&[source], Some(Of { machine: &machine, ids: &ids }), &clock()), |_| folds);
            let listed = |id: &Value| rows.iter().filter(|it| {
                matches!(it, Row::Item(Section::Needs, item) if Some(&*item.key.id) == id.as_str())
            }).count();
            for task in &tasks {
                let (kind, times) = (task["block_kind"].as_str(), task["block_recurrences"].as_i64().unwrap());
                let is_again = task["status"] == "triage" && kind.map_or(times > 0, |it| it != "dependency");
                let waits = task["status"] == "blocked" || is_again;
                prop_assert_eq!(listed(&task["id"]), usize::from(waits), "{}", task);
            }
        }
    }
}
