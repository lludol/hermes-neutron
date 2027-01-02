//! Reads the stored messages of the chat: when it opens, further up, and again if events were missed.

use super::{ChatEvent, ChatKey, ChatView, Heard, Loading};
use crate::{
    find::Searched,
    gateway::{Gateway, Refusal, Subscription},
    ids::{ChatId, ProfileId},
    limits::Why,
    transcript::{self, Event, GAP, Phase, Prompt, PromptKind},
};
use anyhow::Result;
use futures::channel::oneshot;
use gpui::{AppContext, Context, SharedString};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};

/// How many stored rows are read when a chat opens.
const PAGE: usize = 60;

/// The same further up, where most rows can be steps that are hidden, and while the whole chat is searched. Hermes
/// gives no more, and fewer if they are very large.
pub(super) const LARGE_PAGE: usize = 500;

/// What is read when a chat opens.
struct Opened {
    snapshot: Value,
    subscription: Option<Subscription>,
    page: Page,
    /// Those of the running turn.
    events: Vec<Event>,
    /// Those that this app hasn't seen, if no turn runs.
    missed: Vec<Event>,
    last_seq: u64,
    /// Whether events since the last ones that this app has seen are lost.
    has_gap: bool,
}

#[derive(PartialEq)]
pub struct Page {
    pub(super) rows: Vec<Value>,
    pub(super) older: Option<String>,
}

impl Page {
    /// Reads the newest messages of a chat, without following it.
    pub async fn read_ahead(gateway: &Gateway, key: &ChatKey) -> Result<Self> {
        read_page(gateway, newest_page(json!({"session_id": key.id, "profile": key.profile}))).await
    }
}

pub(super) fn newest_page(mut params: Value) -> Value {
    params["order"] = "latest".into();
    params["limit"] = PAGE.into();
    params["inline_images"] = false.into();
    params
}

impl ChatView {
    /// Shows messages that were read ahead, until the chat itself is read.
    pub fn preview(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.loading == Loading::Busy && self.transcript.entries().is_empty() {
            self.replace_rows(page, cx);
            self.open_needed_box(cx);
        }
    }

    /// Reads the chat and follows its events. This also catches up after a lost connection.
    pub(super) fn open(&mut self, cx: &mut Context<Self>) {
        self.read(false, cx);
    }

    /// If `can_fail`, the chat is right as it is, and stays so if this doesn't work.
    fn read(&mut self, can_fail: bool, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        if self.key.is_new() {
            self.loading = Loading::Done;
            // The chat says which model it will use.
            self.load_catalog(cx);
            return cx.notify();
        }
        self.loading = Loading::Busy;
        self.early.clear();
        self.is_reading = true;
        let resume = self.params(json!({"omit_messages": true}));
        let page = self.page_params(None);
        let since = self.params(json!({"last_sequence": 0}));
        self.set_older_error(None, cx);
        let heard = self.heard.clone();
        let (sender, opened) = oneshot::channel();
        // It goes on if nobody waits any more, or else the subscription that it gets would never end.
        let reading = async move { sender.send(read_chat(&gateway, resume, page, since, heard).await).ok() };
        cx.background_spawn(reading).detach();
        self.reading = cx.spawn(async move |this, cx| {
            let Ok(opened) = opened.await else { return };
            this.update(cx, |this, cx| {
                this.is_reading = false;
                if let Err(error) = &opened {
                    this.failed_to_open(error, cx);
                }
                match opened {
                    Ok(opened) => this.show(opened, cx),
                    Err(error) if error.downcast_ref::<Refusal>().is_some_and(Refusal::is_not_found) => {
                        this.loading = Loading::Failed("Hermes doesn't have this chat any more.".into());
                        this.chat_is_gone(cx);
                    }
                    Err(_) if can_fail => {
                        this.loading = Loading::Done;
                        let early = std::mem::take(&mut this.early);
                        this.receive(&early, cx);
                    }
                    Err(error) => this.loading = Loading::Failed(error.to_string().into()),
                }
                // Hermes may have asked for the computer meanwhile.
                cx.emit(ChatEvent::Changed);
                this.redraw(cx);
            })
            .ok();
        });
        cx.notify();
    }

    fn show(&mut self, opened: Opened, cx: &mut Context<Self>) {
        let Opened { snapshot, subscription, page, events, missed, last_seq, has_gap } = opened;
        self.loading = Loading::Done;
        let goes_on = std::mem::take(&mut self.goes_on)
            && !has_gap
            && snapshot["session_id"] == *self.session_id
            && !self.transcript.entries().is_empty();
        if let Some(id) = snapshot["session_id"].as_str() {
            self.session_id = ChatId::new(id);
            self.files.update(cx, |files, _| files.set_chat(&self.session_id));
        }
        self.model.open(&snapshot);
        if !goes_on {
            self.context_read(&snapshot, &page.rows, cx);
        }
        self.subscription = subscription.map(Arc::new);
        self.connecting.looked();
        self.look_after(&snapshot, cx);
        self.follow_source(&snapshot, cx);
        if goes_on {
            return self.take_new(&snapshot, if missed.is_empty() { events } else { missed }, cx);
        }
        self.answering = None;
        self.is_stopping = false;
        self.queue_error = None;
        // What is right already stays as it is, with the user's place in it.
        let last_user_message = transcript::last_user_message(&page.rows);
        let is_same = self.shown.as_ref() == Some(&page) && !page.rows.is_empty();
        self.transcript.take_missed(if missed.is_empty() { &events } else { &missed }, &page.rows);
        let keeps_place = std::mem::take(&mut self.doubt.keeps_place)
            && !self.transcript.entries().is_empty()
            && self.scroller.read(cx).is_scrolled_up();
        if keeps_place {
            // The rows wait until the user comes back to the end.
            let changes = self.transcript.catch_up(&snapshot);
            self.changed(changes, cx);
        } else if !is_same {
            self.replace_rows(page, cx);
        }
        let shown = self.transcript.entries().len();
        self.transcript.join(&snapshot, if keeps_place { &[] } else { &events }, last_user_message);
        let joined = self.transcript.entries().len();
        let has_gap_since = has_given_up(&self.early, &self.session_id, last_seq);
        let mut changes = Vec::new();
        self.read_todos(&snapshot, &events);
        for event in &events {
            self.follow_work(event, cx);
        }
        self.catch_up_side(events.iter().chain(&missed), has_gap, cx);
        self.read_work(cx);
        self.read_goals(cx);
        self.heard = snapshot["replay_epoch"].as_str().map(|epoch| (epoch.to_owned(), last_seq));
        for event in std::mem::take(&mut self.early) {
            if event.session_id == self.session_id && (event.seq > last_seq || event.is_uncounted()) {
                self.remember(&event);
                if self.hear_side(&event, cx) || self.hear_warning(&event, cx) {
                    continue;
                }
                self.follow_work(&event, cx);
                self.follow_todos(&event);
                changes.extend(self.transcript.apply(&event));
                self.model.follow(&event);
                self.follow_context(&event);
                self.follow_goals(&event, cx);
            }
        }
        self.end_todos();
        self.open_reply = self.transcript.open_reply();
        let count = self.transcript.entries().len();
        if keeps_place && joined == shown {
            self.changed(changes, cx);
        } else if !is_same || count != shown || self.transcript.phase != Phase::Idle {
            self.shown = None;
            self.scroller.update(cx, |scroller, cx| scroller.reset(count, cx));
        }
        self.last_phase = self.phase();
        self.follow_connecting();
        self.open_needed_box(cx);
        self.find_origin(cx);
        self.tick(cx);
        self.ask_limits(Why::Chosen, cx);
        if has_gap_since {
            // Hermes sends nothing more until the chat is read once more.
            return self.open(cx);
        }
        // The turn may have ended meanwhile, and nothing else would ask for its rows.
        self.repair(cx);
    }

    /// Takes `events` as if they came now, of which the chat can know the first ones. All else stays as it is.
    fn take_new(&mut self, snapshot: &Value, mut events: Vec<Event>, cx: &mut Context<Self>) {
        let early = std::mem::take(&mut self.early);
        events.retain(|event| is_new(event, &self.heard));
        self.receive(&events, cx);
        self.transcript.take_prompts(snapshot);
        // The end of `events` can have come live too.
        let is_new = |event: &&Event| event.is_uncounted() || is_new(event, &self.heard);
        let early: Vec<_> = early.iter().filter(is_new).cloned().collect();
        self.receive(&early, cx);
        self.changed(Vec::new(), cx);
        self.read_work(cx);
        self.read_goals(cx);
    }

    fn replace_rows(&mut self, page: Page, cx: &mut Context<Self>) {
        // Replies that stay keep their formatted text, so that they don't flicker.
        let mut formatted = HashMap::new();
        for entry in self.transcript.entries().iter().filter(|entry| Some(entry.key) != self.open_reply) {
            if let Some(text) = entry.item.formatted()
                && let Some(reply) = self.replies.remove(&entry.key)
            {
                formatted.insert(text.to_owned(), reply);
            }
        }
        if let Some(returned) = &mut self.returned {
            returned.is_stored |=
                page.rows.iter().any(|row| transcript::is_submission(row, &returned.submission));
        }
        let is_first = self.transcript.entries().is_empty();
        let tasks = self.tasks.keep(self.transcript.entries());
        self.transcript.replace(&page.rows);
        self.older = page.older.clone();
        self.shown = Some(page);
        self.open_reply = None;
        self.replies.clear();
        self.questions.clear();
        for entry in self.transcript.entries() {
            if let Some(text) = entry.item.formatted()
                && let Some(reply) = formatted.remove(text)
            {
                self.replies.insert(entry.key, reply);
            }
        }
        if is_first {
            self.format_first(cx);
        }
        self.expanded.clear();
        self.tasks.restore(tasks, self.transcript.entries());
        self.folds.forget_keys();
        self.folds.find(self.transcript.entries());
        self.tasks.outdate();
        let count = self.transcript.entries().len();
        self.scroller.update(cx, |scroller, cx| scroller.reset(count, cx));
        self.search_again(cx);
    }

    pub(super) fn page_params(&self, cursor: Option<&str>) -> Value {
        let mut params = newest_page(self.params(json!({})));
        if let Some(cursor) = cursor {
            params["cursor"] = cursor.into();
        }
        if cursor.is_some() || self.finder.is_some() {
            params["limit"] = LARGE_PAGE.into();
        }
        params
    }

    pub(super) fn load_older(&mut self, cx: &mut Context<Self>) {
        let (Some(gateway), Some(cursor)) = (self.gateway.clone(), self.older.clone()) else { return };
        if self.is_reading || self.loading != Loading::Done || self.older_error.is_some() {
            return;
        }
        self.is_reading = true;
        let params = self.page_params(Some(&cursor));
        self.reading = cx.spawn(async move |this, cx| {
            let page = read_page(&gateway, params).await;
            this.update(cx, |this, cx| {
                this.is_reading = false;
                match page {
                    Ok(page) => {
                        this.older = page.older;
                        this.shown = None;
                        let count = this.transcript.prepend(&page.rows);
                        this.folds.find(this.transcript.entries());
                        let below = count.checked_sub(1).and_then(|last| this.below(last, cx));
                        this.scroller.update(cx, |scroller, cx| {
                            scroller.prepend(count, cx);
                            // The space above it depends on the entry before.
                            for index in [Some(count), below].into_iter().flatten() {
                                scroller.remeasure_items(index..index + 1, cx);
                            }
                        });
                        // What was read before can be the rest of a box.
                        this.remeasure_box(count, cx);
                        this.open_needed_box(cx);
                        this.show_head(cx);
                        this.find_origin(cx);
                        // The user may have asked for them again, long after the search ended.
                        this.search_again(cx);
                    }
                    // The rest of the chat can still be used, so only its start says so.
                    Err(error) => this.set_older_error(Some(error.to_string().into()), cx),
                }
                cx.notify();
            })
            .ok();
        });
    }

    pub(super) fn set_older_error(&mut self, error: Option<SharedString>, cx: &mut Context<Self>) {
        if self.older_error != error {
            self.older_error = error;
            self.scroller.update(cx, |scroller, cx| scroller.remeasure_items(0..1, cx));
        }
    }

    /// Reads the stored rows again if live events were missed. It waits for the end of the turn, and
    /// leaves a user alone who reads further up.
    pub(super) fn repair(&mut self, cx: &mut Context<Self>) {
        let is_ready = self.transcript.is_stale
            && self.transcript.phase == Phase::Idle
            && self.loading == Loading::Done
            && !self.is_reading
            && !self.scroller.read(cx).is_scrolled_up();
        let Some(gateway) = self.gateway.clone().filter(|_| is_ready) else { return };
        self.is_reading = true;
        let params = self.page_params(None);
        self.reading = cx.spawn(async move |this, cx| {
            let page = read_page(&gateway, params).await;
            this.update(cx, |this, cx| {
                this.is_reading = false;
                // A new turn's text isn't stored yet, so its end tries again.
                if this.transcript.phase == Phase::Idle {
                    this.transcript.is_stale = false;
                    match page {
                        Ok(page) => {
                            this.replace_rows(page, cx);
                            this.open_needed_box(cx);
                        }
                        Err(error) => this.loading = Loading::Failed(error.to_string().into()),
                    }
                }
                cx.notify();
            })
            .ok();
        });
    }

    /// Reads the chat again if Hermes waits for an answer in a turn of another app. That can take long, and until
    /// then nobody would see here what the turn is about.
    pub(super) fn read_question(&mut self, cx: &mut Context<Self>) {
        // Hermes only repeats these for sure.
        let is_repeated =
            |it: &Prompt| !matches!(it.kind, PromptKind::Secret(_) | PromptKind::Command { .. });
        let prompts = &self.transcript.prompts;
        let is_ready = self.transcript.misses_question
            && !prompts.is_empty()
            && prompts.iter().all(is_repeated)
            && self.loading == Loading::Done
            && !self.is_reading
            // What is on its way has its place until Hermes has it.
            && self.answering.is_none()
            && !self.is_preparing
            && self.transcript.queued.is_empty()
            && !self.scroller.read(cx).is_scrolled_up();
        if is_ready {
            self.transcript.misses_question = false;
            self.read(true, cx);
        }
    }
}

async fn read_chat(
    gateway: &Arc<Gateway>,
    resume: Value,
    page: Value,
    mut since: Value,
    heard: Heard,
) -> Result<Opened> {
    let id = |name: &str| resume[name].as_str().unwrap_or_default().to_owned();
    let (session, profile) = (ChatId::new(id("session_id")), ProfileId::new(id("profile")));
    // The chat may be left, or end what it had, before the answer comes.
    let _asking = Subscription::ask(gateway, &session, &profile);
    // Both have to end even if one fails, since the first one subscribes.
    let (snapshot, page) = futures::join!(gateway.call("session.resume", resume), read_page(gateway, page));
    let snapshot = snapshot?;
    let subscription = Subscription::new(gateway, &snapshot, &profile);
    let page = page?;
    let mut last_seq = snapshot["last_sequence"].as_u64().unwrap_or(0);
    let (mut events, mut missed) = (Vec::new(), Vec::new());
    let parse = |answer: Value| answer["events"].as_array().into_iter().flatten().map(Event::parse).collect();
    if snapshot["running"].as_bool().unwrap_or(false) {
        since["replay_epoch"] = snapshot["replay_epoch"].clone();
        // Without them, the text that is being written shows up when its turn ends.
        if let Ok(replay) = gateway.call("session.events.since", since.clone()).await {
            events = parse(replay);
            last_seq = keep_known(&mut events, last_seq);
        }
    }
    // The results of tasks in the background are only among the events. Hermes gives none at all if it doesn't
    // have all of them any more, so only those are asked for that are new here.
    let heard = heard.filter(|(epoch, _)| snapshot["replay_epoch"] == epoch.as_str());
    let mut has_gap = heard.is_none();
    if let Some((epoch, seq)) = heard
        && events.is_empty()
        && seq < last_seq
    {
        since["replay_epoch"] = epoch.into();
        since["last_sequence"] = seq.into();
        let answer = gateway.call("session.events.since", since).await;
        has_gap = answer.as_ref().map_or(true, |answer| answer["snapshot_required"] == true);
        missed = answer.map(parse).unwrap_or_default();
    }
    Ok(Opened { snapshot, subscription, page, events, missed, last_seq, has_gap })
}

/// Drops the repeated events that the snapshot of the chat can't have, which knows all up to `last_seq`, and returns the
/// last one that stays. Between the two answers, the turn can end or ask something. The snapshot is taken over after
/// these events, so that would be forgotten, and the chat would say for hours that Hermes works. It came live too, and
/// counts from there. Text and tools can stay, or what is stored by now would show twice.
fn keep_known(events: &mut Vec<Event>, last_seq: u64) -> u64 {
    let is_content = |event: &&Event| {
        let kind = event.kind.as_str();
        matches!(kind, "message.delta" | "message.interim" | "thinking.delta")
            || kind.starts_with("reasoning.")
            || kind.starts_with("tool.")
    };
    let later = events.iter().filter(|event| event.seq > last_seq).take_while(is_content);
    let last = later.map(|event| event.seq).fold(last_seq, u64::max);
    events.retain(|event| event.seq <= last);
    last
}

/// Whether the chat hasn't seen an event yet.
fn is_new(event: &Event, heard: &Heard) -> bool {
    heard.as_ref().is_none_or(|(_, seq)| event.seq > *seq)
}

/// Whether Hermes gave up on sending the events of a chat after the snapshot that knows all up to `last_seq`.
fn has_given_up(early: &[Event], chat: &ChatId, last_seq: u64) -> bool {
    let is_later = |event: &Event| event.payload["latest_seq"].as_u64().is_none_or(|seq| seq > last_seq);
    early.iter().any(|event| event.kind == GAP && event.session_id == *chat && is_later(event))
}

pub(super) async fn read_page(gateway: &Gateway, params: Value) -> Result<Page> {
    let mut answer = gateway.call("session.transcript", params).await?;
    let rows = match answer["rows"].take() {
        Value::Array(rows) => rows,
        _ => Vec::new(),
    };
    Ok(Page { rows, older: answer["next_cursor"].as_str().map(str::to_owned) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Transcript;

    /// What Hermes knows and sends of one chat.
    #[derive(Default)]
    struct Hermes {
        events: Vec<Event>,
        /// What it says of the chat after each event.
        snapshots: Vec<Value>,
        pending: Vec<Value>,
        prompts: Vec<Value>,
        generation: u64,
    }

    impl Hermes {
        fn send(&mut self, kind: &str, message: Option<&str>, payload: Value) {
            let seq = self.events.len() as u64 + 1;
            let is_running = self.pending.iter().any(|row| row["status"] == "started");
            self.snapshots.push(json!({"running": is_running, "last_sequence": seq, "pending": self.pending,
                "prompts": self.prompts, "execution_generation": self.generation}));
            let event = json!({"type": kind, "session_id": "chat", "seq": seq, "payload": payload,
                "execution_generation": message.map(|_| self.generation), "admission_id": message});
            self.events.push(Event::parse(&event));
        }

        fn info(&mut self) {
            let is_running = self.pending.iter().any(|row| row["status"] == "started");
            self.send("session.info", None, json!({"running": is_running, "pending": self.pending}));
        }

        fn admit(&mut self, name: &str, text: &str) {
            self.pending
                .push(json!({"admission_id": name, "input_id": format!("{name}-own"), "status": "queued",
                "text": text, "automation": name.starts_with("news")}));
            self.info();
        }

        fn start(&mut self, name: &str) {
            self.generation += 1;
            for row in self.pending.iter_mut().filter(|row| row["admission_id"] == name) {
                row["status"] = "started".into();
            }
            let card = if name.starts_with("news") { "A command has ended" } else { "" };
            self.send("message.start", Some(name), json!({"turn_id": name, "display_text": card}));
            self.info();
        }

        fn tool(&mut self, name: &str) {
            let tool = json!({"tool_id": format!("tool-{}", self.events.len()), "name": "terminal"});
            self.send("tool.start", Some(name), tool.clone());
            self.send("tool.complete", Some(name), tool);
        }

        fn ask(&mut self, name: &str) {
            let ask = json!({"kind": "clarify", "prompt_id": "p", "execution_generation": self.generation,
                "question": "Which one?"});
            self.prompts.push(ask.clone());
            self.send("clarify.request", Some(name), ask);
        }

        /// A turn that says nothing has an empty text.
        fn end(&mut self, name: &str, text: &str) {
            if !text.is_empty() {
                let words = json!({"turn_id": name, "segment": 0, "offset": 0, "text": text});
                self.send("message.delta", Some(name), words);
            }
            self.pending.retain(|row| row["admission_id"] != name);
            let end = json!({"text": text, "status": "complete", "outcome": "completed"});
            self.send("message.complete", Some(name), end);
            self.info();
        }
    }

    /// Turns with news, another one that came meanwhile and got no answer, and a message with a picture.
    fn hermes() -> Hermes {
        let mut hermes = Hermes::default();
        hermes.admit("news-1", "The tests have passed.");
        hermes.start("news-1");
        hermes.tool("news-1");
        hermes.admit("news-2", "The server has ended.");
        hermes.end("news-1", "All tests are fine.");
        hermes.start("news-2");
        hermes.end("news-2", "");
        hermes.admit("photo", "What is this?\n@image:/srv/photo.png");
        hermes.start("photo");
        hermes.tool("photo");
        hermes.end("photo", "A palm.");
        hermes.admit("news-3", "The copy is done.");
        hermes.start("news-3");
        hermes.tool("news-3");
        hermes.end("news-3", "Good.");
        hermes
    }

    /// Reads the chat as `read_chat` and `show` do: Hermes took the snapshot after the event `at`, and repeated those up
    /// to `until`.
    fn read(chat: &mut Transcript, hermes: &Hermes, at: usize, until: usize) {
        let snapshot = &hermes.snapshots[at];
        let (mut events, mut last) = (Vec::new(), at as u64 + 1);
        if snapshot["running"] == true {
            events = hermes.events[..=until].to_vec();
            last = keep_known(&mut events, last);
        }
        chat.join(snapshot, &events, None);
        // The connection has the chat since the snapshot, so all of these came live.
        for event in hermes.events[at + 1..].iter().filter(|event| event.seq > last) {
            chat.apply(event);
        }
    }

    #[test]
    fn a_chat_that_sees_all_events_rests_after_them() {
        let hermes = hermes();
        let mut chat = Transcript::default();
        for (event, snapshot) in hermes.events.iter().zip(&hermes.snapshots) {
            chat.apply(event);
            assert_eq!(chat.phase == Phase::Working, snapshot["running"] == true, "{event:?}");
        }
        assert!(chat.queued.is_empty());
    }

    /// The turn can end, and the next one start, before Hermes repeats its events.
    #[test]
    fn a_chat_that_is_read_at_any_time_rests_in_the_end() {
        let hermes = hermes();
        for at in 0..hermes.events.len() {
            for until in at..hermes.events.len() {
                for was_open in [false, true] {
                    let mut chat = Transcript::default();
                    if was_open {
                        hermes.events[..=at].iter().for_each(|event| _ = chat.apply(event));
                    }
                    read(&mut chat, &hermes, at, until);
                    assert_eq!((chat.phase, chat.queued.len()), (Phase::Idle, 0), "{at} {until}");
                }
            }
        }
    }

    #[test]
    fn a_question_that_comes_while_the_chat_is_read_is_shown() {
        let mut hermes = Hermes::default();
        hermes.admit("one", "Buy tea.");
        hermes.start("one");
        let at = hermes.events.len() - 1;
        hermes.tool("one");
        hermes.ask("one");
        let mut chat = Transcript::default();
        read(&mut chat, &hermes, at, hermes.events.len() - 1);
        assert_eq!((chat.phase, chat.prompts.len()), (Phase::Working, 1));
    }

    #[test]
    fn text_and_tools_are_taken_from_what_hermes_repeats() {
        let mut hermes = Hermes::default();
        hermes.admit("one", "Buy tea.");
        hermes.start("one");
        let at = hermes.events.len() as u64;
        hermes.tool("one");
        hermes.end("one", "Done.");
        let mut events = hermes.events.clone();
        // Two of the tool and one of the text, but not the end.
        assert_eq!((keep_known(&mut events, at), events.len() as u64), (at + 3, at + 3));
        assert_eq!((keep_known(&mut Vec::new(), 7), keep_known(&mut events, at + 3)), (7, at + 3));
    }

    #[test]
    fn a_gap_counts_if_it_came_after_the_snapshot() {
        let gap = |chat: &str, payload: Value| {
            Event::parse(&json!({"type": GAP, "session_id": chat, "payload": payload}))
        };
        let chat = ChatId::new("chat");
        let has = |event: Event| has_given_up(&[event], &chat, 7);
        assert!(has(gap("chat", json!({"latest_seq": 8}))) && has(gap("chat", json!({}))));
        assert!(!has(gap("chat", json!({"latest_seq": 7}))) && !has(gap("other", json!({"latest_seq": 8}))));
        assert!(!has_given_up(&hermes().events, &chat, 0));
    }

    /// The user writes in a chat that gets no events any more. Its turn runs unseen, and the message waits here.
    #[test]
    fn a_message_that_was_answered_unseen_leaves_the_queue() {
        let hermes = hermes();
        for keeps_place in [false, true] {
            let mut chat = Transcript::default();
            hermes.events[..6].iter().for_each(|event| _ = chat.apply(event));
            chat.send(&"photo-own".into(), "What is this?".into(), 1.);
            chat.accepted(&"photo-own".into(), &"photo".into());
            assert_eq!((chat.phase, chat.queued.len()), (Phase::Working, 2));
            let last = hermes.snapshots.last().unwrap();
            if keeps_place {
                chat.catch_up(last);
            }
            chat.join(last, &[], None);
            assert_eq!((chat.phase, chat.queued.len()), (Phase::Idle, 0));
        }
    }

    /// The connection is changed at any moment, and Hermes says the rest over the new one.
    #[test]
    fn a_chat_with_another_connection_shows_the_same_as_before() {
        let hermes = hermes();
        let shown = |chat: &Transcript| {
            let entries = chat.entries().iter().map(|entry| format!("{:?}", entry.item)).collect::<Vec<_>>();
            (entries, chat.phase, chat.queued.len(), chat.is_stale)
        };
        let mut all = Transcript::default();
        hermes.events.iter().for_each(|event| _ = all.apply(event));
        for at in 1..hermes.events.len() {
            let mut chat = Transcript::default();
            hermes.events[..at].iter().for_each(|event| _ = chat.apply(event));
            let heard = Some(("epoch".to_owned(), at as u64));
            // Hermes repeats all of a running turn, also what was seen.
            let new = hermes.events.iter().filter(|event| is_new(event, &heard));
            new.for_each(|event| _ = chat.apply(event));
            assert_eq!(shown(&chat), shown(&all), "{at}");
        }
    }

    /// Someone reads further up while the chat finds out that it missed the end.
    #[test]
    fn a_chat_that_missed_the_end_catches_up_in_its_place() {
        let hermes = hermes();
        let end = hermes.events.iter().rposition(|event| event.kind == "tool.complete").unwrap_or(0);
        let mut chat = Transcript::default();
        hermes.events[..end].iter().for_each(|event| _ = chat.apply(event));
        assert_eq!(chat.phase, Phase::Working);
        let before = chat.entries().len();
        let last = hermes.snapshots.last().unwrap();
        assert_eq!(chat.catch_up(last).len(), 1);
        chat.join(last, &[], None);
        assert_eq!((chat.phase, chat.is_stale, chat.entries().len()), (Phase::Idle, true, before));
    }
}
