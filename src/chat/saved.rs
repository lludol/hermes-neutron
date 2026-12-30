//! The routines that Hermes added, changed, paused or deleted in this chat, each in a box at that place. One that it
//! saved without a question can be undone there. The box always says what is true now, and not only what was done.

use super::{
    ChatEvent, ChatView,
    guard::{Look, guard},
};
use crate::{
    ago::{user_zone, when},
    api::{Request, Session, escape},
    ask,
    files::{file_buttons, named_box},
    ids::{ChatId, RoutineId},
    routines::{
        RoutineKey, RoutineRef, START_TIME,
        calls::{self, Changed, Listed},
        job::{Routine, State},
        saved::{Act, Call, Saved, Undo},
    },
    theme::{Theme, routines_icon, title_tooltip},
    transcript::{Event, Item, string},
};
use gpui::{
    AnyElement, AnyWindowHandle, AppContext, Context, Entity, SharedString, Task, Window, div, prelude::*,
};
use gpui_kit::component::{Disableable, Sizable, button::Button};
use jiff::{Timestamp, tz::TimeZone};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use ureq::http::Method;

/// How many stored messages of a turn are searched for an answer. Hermes gives no more.
const MESSAGES: usize = 120;

/// How much Hermes gives of each answer, in characters. The one about a routine is much shorter.
const ANSWER: usize = 8192;

/// A run changes its routine a few times in a row.
const PAUSE: Duration = Duration::from_secs(1);

const UNSURE: &str = "Hermes didn't answer, so it may be deleted or not.";

const GONE: &str = "Hermes doesn't have it any more";

/// What is known of the routines that the boxes are about.
#[derive(Default)]
pub(super) struct Saves {
    /// The messages whose turns were asked for their answers, once for each connection.
    asked: HashSet<i64>,
    /// One question at a time, since its answer has the next turns too.
    is_asking_answers: bool,
    /// All routines of the profile, as Hermes has them now.
    jobs: Vec<Value>,
    /// Those of this chat that Hermes doesn't have any more.
    gone: HashSet<RoutineId>,
    /// Hermes said something about its routines, or that it can't.
    is_read: bool,
    /// This Hermes has no routines for this profile that could be opened.
    is_unserved: bool,
    is_asking: bool,
    /// Something may have changed since it was asked.
    is_outdated: bool,
    /// Looks again after the next run was due.
    due: Option<Task<()>>,
    undoing: Option<RoutineId>,
    /// What the user undid since the chat is here.
    undone: HashSet<RoutineId>,
    /// Why one wasn't undone.
    errors: HashMap<RoutineId, SharedString>,
    looks: HashMap<RoutineId, Entity<Look>>,
}

impl Saves {
    pub fn reconnected(&mut self) {
        self.asked.clear();
        self.is_outdated = true;
    }

    fn job(&self, id: &RoutineId) -> Option<&Value> {
        self.jobs.iter().find(|job| job["id"] == **id)
    }

    /// Whether there is a button for it. Before Hermes was asked, it can't be used.
    fn can_undo(&self, saved: &Saved) -> bool {
        let is_new = saved.is_unasked && !self.is_unserved && !self.gone.contains(&saved.id);
        is_new
            && self
                .job(&saved.id)
                .is_none_or(|job| matches!(saved.undo(job, None), Undo::Now | Undo::Ask { .. }))
    }

    /// Takes over the list of the profile. `ids` are the routines that were here when it was asked for.
    fn answered(&mut self, listed: Listed, ids: &[RoutineId]) {
        (self.is_asking, self.is_read) = (false, true);
        match listed {
            Listed::Jobs(jobs) => {
                (self.jobs, self.is_unserved) = (jobs, false);
                self.errors.retain(|_, why| why != UNSURE);
                self.gone = ids.iter().filter(|id| self.job(id).is_none()).cloned().collect();
            }
            Listed::Unknown | Listed::NotServed => self.is_unserved = true,
            // What was read before is still the best that is known.
            Listed::Refused { .. } | Listed::Lost(_) => {}
        }
    }
}

/// How an Undo went.
#[derive(Debug, PartialEq)]
enum Undone {
    Done,
    /// It was gone before.
    Gone,
    /// The user has to know first that it ran, as `mark` says.
    Ask {
        mark: String,
        job: Value,
    },
    /// It is still there, or nobody knows.
    Failed(String),
}

/// Deletes a routine, which blocks, if it is still what Hermes saved. It goes out once. Without an answer, it looks
/// whether the routine is gone.
fn undo(session: &Session, key: &RoutineKey, chat: &ChatId, saved: &Saved, agreed: Option<&str>) -> Undone {
    let mut found = None;
    let answer = calls::change(session, key, &calls::undo(key, chat), |job| {
        let state = saved.undo(job, agreed);
        let is_ready = state == Undo::Now;
        found = Some((state, job.clone()));
        (!is_ready).then(String::new)
    });
    let list = || calls::listed(calls::send(session, &calls::list(&key.profile)));
    how_it_went(calls::changed(answer), found, &key.id, list)
}

fn how_it_went(
    changed: Changed,
    found: Option<(Undo, Value)>,
    id: &RoutineId,
    list: impl FnOnce() -> Listed,
) -> Undone {
    match (found, changed) {
        (Some((Undo::Ask { mark }, job)), _) => Undone::Ask { mark, job },
        (Some((Undo::Changed, _)), _) => Undone::Failed("It has changed, so it wasn't deleted.".into()),
        (Some((Undo::Finished, _)), _) => Undone::Failed("It is finished, so it wasn't deleted.".into()),
        (_, Changed::Done(_)) => Undone::Done,
        (_, Changed::Gone) => Undone::Gone,
        (_, Changed::Refused(why)) => Undone::Failed(format!("It wasn't deleted. {why}")),
        (_, Changed::Unknown(_)) => match list() {
            Listed::Jobs(jobs) if jobs.iter().all(|job| job["id"] != **id) => Undone::Done,
            Listed::Jobs(_) => Undone::Failed("Hermes didn't answer, and the routine is still there.".into()),
            _ => Undone::Failed(UNSURE.into()),
        },
    }
}

/// What the user loses with a routine that ran.
fn question(routine: &Routine, now: Timestamp, user: &TimeZone) -> String {
    let title = &routine.title;
    let (start, ends) = match routine.last {
        _ if routine.is_running => (format!("“{title}” runs now."), "stops it and "),
        Some(last) => (format!("“{title}” ran already: {}.", when(last, now, user)), ""),
        None => (format!("Hermes already tried to run “{title}”."), ""),
    };
    format!(
        "{start} This {ends}deletes the routine, with what Hermes kept of its runs. The chats of its runs stay, and what \
        they did isn't undone."
    )
}

/// When it runs, and what is true of it now.
fn status(saved: &Saved, routine: &Routine, job: Option<&Value>, now: Timestamp, user: &TimeZone) -> String {
    let is_changed = saved.act == Act::Added && job.is_some_and(|job| saved.undo(job, None) == Undo::Changed);
    let is_only_paused = is_changed && routine.state == State::Paused;
    let next = match (routine.state, routine.next) {
        _ if routine.is_running => Some("Running now".into()),
        (State::Paused, _) => Some("Paused".into()),
        (State::Finished, _) => Some("Finished".into()),
        (_, Some(next)) if next <= now => Some("Not started yet".into()),
        // Its schedule says that already, or that it ran or was changed matters more. The line has no space for all.
        (_, Some(_)) if routine.is_once || routine.last.is_some() || is_changed => None,
        (_, Some(next)) => Some(format!("Next run: {}", when(next, now, user))),
        (_, None) => None,
    };
    let last = routine.last.filter(|_| !routine.is_running);
    let last = last.map(|_| format!("Last run: {}", routine.last_in_words(now, user)));
    let changed = (is_changed && !is_only_paused).then(|| "Changed since then".to_owned());
    let parts = [changed, Some(routine.plan().to_string()), next, last];
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

impl ChatView {
    fn routine_key(&self, id: &RoutineId) -> RoutineKey {
        RoutineKey { machine: self.key.machine.clone(), profile: self.key.profile.clone(), id: id.clone() }
    }

    /// Asks for what the box or the row of an entry needs, once the entry is drawn.
    pub(super) fn ask_about_call(&mut self, index: usize, is_in_use: bool, cx: &mut Context<Self>) {
        let tool = match self.transcript.entries().get(index).map(|entry| &entry.item) {
            Some(Item::Tool(tool)) => tool,
            // The message that it answers can be further up, where nobody has looked yet.
            Some(Item::Ended(_)) => {
                let asked = &self.saves.asked;
                let next = self.transcript.maybe_answered(index).find(|row| !asked.contains(row));
                return next.into_iter().for_each(|row| self.read_answers(row, cx));
            }
            _ => return,
        };
        match tool.call.as_deref() {
            Some(Call::Unanswered { question: Some(row), .. }) => {
                let row = *row;
                self.read_answers(row, cx);
            }
            Some(Call::Known(saved)) if saved.act != Act::Deleted => self.read_routines(cx),
            Some(Call::Handed(task)) => {
                let task = task.row();
                if let Some(id) = task.task {
                    let (id, board) = (id.clone(), task.board.to_owned());
                    self.look_at_task(id, board, is_in_use, cx);
                }
            }
            _ => {}
        }
    }

    /// Reads what the tools of a turn answered. Without that, there is only the row of the tool, as before.
    fn read_answers(&mut self, row: i64, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone().filter(|_| self.is_live()) else { return };
        if self.saves.is_asking_answers || !self.saves.asked.insert(row) {
            return;
        }
        self.saves.is_asking_answers = true;
        let path = format!(
            "/api/sessions/{}/messages/around?row_id={row}&limit={MESSAGES}&tool_preview_chars={ANSWER}&profile={}",
            escape(&self.session_id),
            escape(&self.key.profile)
        );
        let request = Request { method: Method::GET, path, body: None, patience: None };
        let asking = cx.background_spawn(async move { session.run(|client| client.send(&request)) });
        cx.spawn(async move |this, cx| {
            let answer = asking.await;
            this.update(cx, |this, cx| {
                this.saves.is_asking_answers = false;
                let keys = match &answer {
                    Ok((200, answer)) => this.transcript.answer_calls(&answer["messages"]),
                    _ => Vec::new(),
                };
                this.remeasure_all(&keys, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Asks for the routines of the profile, if something may have changed since the last time.
    fn read_routines(&mut self, cx: &mut Context<Self>) {
        let is_needed = !self.saves.is_read || self.saves.is_outdated;
        let Some(session) = self.session.clone().filter(|_| self.is_live() && is_needed) else { return };
        if self.saves.is_asking {
            return;
        }
        (self.saves.is_asking, self.saves.is_outdated) = (true, false);
        let pause = if self.saves.is_read { PAUSE } else { Duration::ZERO };
        let request = calls::list(&self.key.profile);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(pause).await;
            let ids = this.update(cx, |this, _| {
                this.transcript.saved_routines().map(|(_, saved)| saved.id.clone()).collect::<Vec<_>>()
            });
            let Ok(ids) = ids else { return };
            let answer = cx.background_spawn(async move { calls::send(&session, &request) }).await;
            this.update(cx, |this, cx| {
                this.saves.answered(calls::listed(answer), &ids);
                this.look_when_due(cx);
                this.routines_changed(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Looks again once the next run has begun, which Hermes doesn't say for sure.
    fn look_when_due(&mut self, cx: &mut Context<Self>) {
        let (zone, now) = (user_zone(), Timestamp::now());
        let routines = self.transcript.saved_routines().filter_map(|(_, saved)| {
            let key = self.routine_key(&saved.id);
            Routine::parse(&key.machine, &key.profile, self.saves.job(&saved.id)?, &zone, now)?.next
        });
        let next =
            routines.map(|next| next.as_second() + START_TIME - now.as_second()).filter(|it| *it > 0).min();
        self.saves.due = next.and_then(|seconds| u64::try_from(seconds).ok()).map(|seconds| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(seconds)).await;
                this.update(cx, |this, cx| this.outdate_routines(cx)).ok();
            })
        });
    }

    /// The boxes ask again when they are drawn.
    fn outdate_routines(&mut self, cx: &mut Context<Self>) {
        self.saves.is_outdated = true;
        self.redraw(cx);
    }

    /// Hermes says that routines changed, or that chats did, of which the runs are some.
    pub(super) fn follow_routines(&mut self, events: &[Event], cx: &mut Context<Self>) {
        if self.transcript.saved_routines().next().is_none() {
            return;
        }
        let is_running = |id: &RoutineId| {
            let job = self.saves.job(id);
            job.is_some_and(|job| matches!(string(&job["latest_execution"], "status"), "claimed" | "running"))
        };
        let has_run = events.iter().any(|event| event.kind == "sessions.changed")
            && self.transcript.saved_routines().any(|(_, saved)| is_running(&saved.id));
        if has_run || events.iter().any(|event| event.kind == "cron.changed" || event.is_about_routines()) {
            self.outdate_routines(cx);
        }
    }

    /// All boxes may have another height now.
    fn routines_changed(&mut self, cx: &mut Context<Self>) {
        let keys: Vec<_> = self.transcript.saved_routines().map(|(key, _)| key).collect();
        self.remeasure_all(&keys, cx);
    }

    /// Looks at the boxes with a button that deletes, for the messages, which are cached.
    pub(super) fn follow_saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.transcript.saved_routines().filter(|(_, saved)| self.saves.can_undo(saved));
        let ids: Vec<_> = ids.map(|(_, saved)| saved.id.clone()).collect();
        let looks =
            ids.into_iter().map(|id| (id.clone(), Look::follow(format!("undo-{id}").into(), window, cx)));
        self.saves.looks = looks.collect();
    }

    fn undo_routine(
        &mut self,
        id: &RoutineId,
        agreed: Option<String>,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        let saved = self.transcript.new_routine(id).cloned();
        let session = self.session.clone().filter(|_| self.is_connected() && self.saves.undoing.is_none());
        let (Some(saved), Some(session)) = (saved, session) else { return };
        self.saves.undoing = Some(id.clone());
        self.saves.errors.remove(id);
        self.routines_changed(cx);
        let (id, key, chat) = (id.clone(), self.routine_key(id), self.session_id.clone());
        let undoing =
            cx.background_spawn(async move { undo(&session, &key, &chat, &saved, agreed.as_deref()) });
        cx.spawn(async move |this, cx| {
            let undone = undoing.await;
            let asked = this.update(cx, |this, cx| this.undone(&id, undone, cx));
            let Ok(Some((mark, text))) = asked else { return };
            let ask = move |_, window: &mut Window, cx: &mut gpui::App| {
                let handle = window.window_handle();
                ask::confirm("Delete this routine?", text, "Delete", window, cx, move |cx| {
                    this.update(cx, |this, cx| this.undo_routine(&id, Some(mark.clone()), handle, cx)).ok();
                });
            };
            window.update(cx, ask).ok();
        })
        .detach();
    }

    /// Takes over how it went. If the user has to be asked, returns what the question is about, and its text.
    fn undone(&mut self, id: &RoutineId, undone: Undone, cx: &mut Context<Self>) -> Option<(String, String)> {
        self.saves.undoing = None;
        let mut asks = None;
        match undone {
            Undone::Done | Undone::Gone => {
                self.saves.jobs.retain(|job| job["id"] != **id);
                self.saves.gone.insert(id.clone());
                if undone == Undone::Done {
                    self.saves.undone.insert(id.clone());
                }
                cx.emit(ChatEvent::RoutinesChanged);
            }
            Undone::Ask { mark, job } => {
                let (key, zone, now) = (self.routine_key(id), user_zone(), Timestamp::now());
                let routine = Routine::parse(&key.machine, &key.profile, &job, &zone, now);
                asks = routine.map(|routine| (mark, question(&routine, now, &zone)));
            }
            Undone::Failed(why) => _ = self.saves.errors.insert(id.clone(), why.into()),
        }
        self.saves.is_outdated = true;
        self.routines_changed(cx);
        asks
    }

    /// What Hermes did to a routine here, and what is true of it now.
    pub(super) fn saved_routine(
        &self,
        entry: u64,
        saved: &Saved,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let saves = &self.saves;
        let (zone, now, key) = (user_zone(), Timestamp::now(), self.routine_key(&saved.id));
        let job = saves.job(&saved.id);
        let routine = match job {
            Some(job) => Routine::parse(&key.machine, &key.profile, job, &zone, now),
            None => saved.routine(&key, &zone, now),
        };
        let is_gone = saved.act == Act::Deleted || saves.gone.contains(&saved.id);
        let is_undoing = saves.undoing.as_ref() == Some(&saved.id);
        // The status says it once the list is read again, such as that it was changed.
        let error = saves.errors.get(&saved.id).filter(|_| saves.can_undo(saved));
        let note = match (&routine, error) {
            (_, Some(error)) => Some(error.clone()),
            _ if saves.undone.contains(&saved.id) => Some(format!("Undone. {GONE}.").into()),
            (Some(routine), _) if saved.act == Act::Deleted => Some(routine.plan()),
            _ if is_gone => Some(GONE.into()),
            (Some(routine), _) => Some(status(saved, routine, job, now, &zone).into()),
            _ => None,
        };
        let color = if error.is_some() { theme.error } else { theme.muted };
        let title = SharedString::from(format!("{} “{}”", saved.act.title(), saved.title));
        let name =
            div().id(("saved-title", entry)).truncate().tooltip(title_tooltip(title.clone())).child(title);

        let undo = saves.can_undo(saved).then(|| {
            let id = saved.id.clone();
            let label = if is_undoing { "Undoing…" } else { "Undo" };
            let can_click = self.is_connected() && saves.is_read && saves.undoing.is_none();
            let button = Button::new(("undo", entry)).xsmall().outline().label(label).disabled(!can_click);
            button.on_click(cx.listener(move |this, _, window, cx| {
                this.undo_routine(&id, None, window.window_handle(), cx);
            }))
        });
        let open = (!is_gone && !saves.is_unserved).then(|| {
            let title = routine.as_ref().map_or_else(|| saved.title.clone().into(), |it| it.title.clone());
            let routine = RoutineRef { routine: key, title };
            let button = Button::new(("open-routine", entry)).xsmall().outline().label("Open");
            button.on_click(cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::OpenRoutine(routine.clone()))))
        });
        let has_buttons = undo.is_some() || open.is_some();
        let buttons = if has_buttons { file_buttons() } else { div() }.children(undo).children(open);
        let id = SharedString::from(format!("saved-{entry}"));
        let note = note.map(|note| (note, color));
        let shown = named_box(id, routines_icon(), div().child(name), note, error.is_some(), buttons, theme);
        let shown = div().max_w_full().child(shown);
        match saves.looks.get(&saved.id).filter(|_| saved.is_unasked) {
            Some(look) => guard(shown, look).into_any_element(),
            None => shown.into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routines::saved::tests::{answer, args};
    use serde_json::json;

    fn saved() -> Saved {
        match Call::parse("cronjob_manage", &args("Look"), &answer("a1", "Bike prices", "Look")) {
            Some(Call::Known(saved)) => saved,
            _ => panic!(),
        }
    }

    fn job(more: Value) -> Value {
        let mut job = json!({"id": "a1", "name": "Bike prices", "prompt": "Look", "deliver": "inbox",
            "schedule_display": "0 9 * * *", "schedule": {"kind": "cron", "expr": "0 9 * * *"},
            "next_run_at": "2026-12-28T09:00:00Z", "enabled": true, "state": "scheduled"});
        for (key, value) in more.as_object().unwrap() {
            job[key] = value.clone();
        }
        job
    }

    fn now() -> Timestamp {
        "2026-12-27T12:00:00Z".parse().unwrap()
    }

    fn routine(job: &Value) -> Routine {
        Routine::parse(&"home".into(), &"default".into(), job, &TimeZone::UTC, now()).unwrap()
    }

    fn said(more: Value) -> String {
        let job = job(more);
        status(&saved(), &routine(&job), Some(&job), now(), &TimeZone::UTC)
    }

    #[test]
    fn says_what_is_true_now() {
        assert_eq!(said(json!({})), "Every day at 09:00 · Next run: Tomorrow at 09:00");
        assert_eq!(said(json!({"state": "paused", "enabled": false})), "Every day at 09:00 · Paused");
        assert_eq!(said(json!({"deliver": "telegram"})), "Changed since then · Every day at 09:00");
        let running = json!({"latest_execution": {"id": "x", "status": "running"}});
        assert_eq!(said(running), "Every day at 09:00 · Running now");
        assert_eq!(
            said(json!({"next_run_at": "2026-12-27T11:59:00Z"})),
            "Every day at 09:00 · Not started yet"
        );
    }

    #[test]
    fn a_question_says_what_is_lost() {
        let ask = |more: Value| question(&routine(&job(more)), now(), &TimeZone::UTC);
        let running = ask(json!({"latest_execution": {"id": "x", "status": "running"}}));
        assert!(running.starts_with("“Bike prices” runs now. This stops it and deletes the routine"));
        let ran = ask(json!({"last_run_at": "2026-12-27T09:00:00Z", "last_status": "ok"}));
        assert!(ran.starts_with("“Bike prices” ran already: Today at 09:00. This deletes the routine"));
    }

    #[test]
    fn a_routine_goes_only_from_what_was_looked_at() {
        let went = |changed, found: Option<Undo>, listed: Option<Listed>| {
            let found = found.map(|undo| (undo, Value::Null));
            how_it_went(changed, found, &"a1".into(), || listed.unwrap())
        };
        let unsent = || Changed::Refused(String::new());
        let ask = Undo::Ask { mark: "x".into() };
        assert_eq!(went(unsent(), Some(ask), None), Undone::Ask { mark: "x".into(), job: Value::Null });
        assert!(matches!(went(unsent(), Some(Undo::Changed), None), Undone::Failed(_)));
        assert_eq!(went(Changed::Done(Value::Null), Some(Undo::Now), None), Undone::Done);
        assert_eq!(went(Changed::Gone, None, None), Undone::Gone);
        // Without an answer, the list says it.
        let lost = |listed| went(Changed::Unknown("Oh".into()), Some(Undo::Now), Some(listed));
        assert_eq!(lost(Listed::Jobs(vec![json!({"id": "b2"})])), Undone::Done);
        let Undone::Failed(why) = lost(Listed::Jobs(vec![json!({"id": "a1"})])) else { panic!() };
        assert!(why.contains("still there"));
        assert_eq!(lost(Listed::Lost("Oh".into())), Undone::Failed(UNSURE.into()));
    }

    #[test]
    fn only_what_was_here_before_the_question_is_gone() {
        let mut saves = Saves::default();
        assert!(saves.can_undo(&saved()));
        saves.answered(Listed::Jobs(Vec::new()), &[]);
        assert!(saves.gone.is_empty() && saves.can_undo(&saved()));
        saves.answered(Listed::Jobs(Vec::new()), &["a1".into()]);
        assert!(!saves.can_undo(&saved()));
        saves.answered(Listed::Jobs(vec![job(json!({}))]), &["a1".into()]);
        assert!(saves.can_undo(&saved()));
        saves.answered(Listed::Lost("Oh".into()), &["a1".into()]);
        assert!(saves.can_undo(&saved()) && saves.job(&"a1".into()).is_some());
        saves.answered(Listed::Jobs(vec![job(json!({"name": "Other"}))]), &["a1".into()]);
        assert!(!saves.can_undo(&saved()));
        saves.answered(Listed::Unknown, &["a1".into()]);
        assert!(saves.is_unserved);
    }
}
