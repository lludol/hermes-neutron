//! Reads the stored messages of the chat: when it opens, further up, and again if events were missed.

use super::{ChatEvent, ChatKey, ChatView, Heard, Loading};
use crate::{
    find::Searched,
    gateway::{Gateway, Refusal, Subscription},
    ids::{ChatId, ProfileId},
    limits::Why,
    transcript::{self, Event, Item, Phase, Prompt, PromptKind},
};
use anyhow::Result;
use futures::channel::oneshot;
use gpui::{AppContext, Context, SharedString};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};

/// How many stored rows are read at once.
const PAGE: usize = 60;

/// The same while the whole chat is searched. Hermes gives no more.
const LARGE_PAGE: usize = 500;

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
        if let Some(id) = snapshot["session_id"].as_str() {
            self.session_id = ChatId::new(id);
            self.files.update(cx, |files, _| files.set_chat(&self.session_id));
        }
        self.model.open(&snapshot);
        self.context_read(&snapshot, &page.rows, cx);
        self.subscription = subscription.map(Arc::new);
        self.look_after(&snapshot, cx);
        self.answering = None;
        self.is_stopping = false;
        self.queue_error = None;
        // What is right already stays as it is, with the user's place in it.
        let last_user_message = transcript::last_user_message(&page.rows);
        let is_same = self.shown.as_ref() == Some(&page) && !page.rows.is_empty();
        self.transcript.take_missed(if missed.is_empty() { &events } else { &missed }, &page.rows);
        if !is_same {
            self.replace_rows(page, cx);
        }
        let shown = self.transcript.entries().len();
        self.transcript.join(&snapshot, &events, last_user_message);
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
                if self.hear_side(&event, cx) {
                    continue;
                }
                self.follow_work(&event, cx);
                self.follow_todos(&event);
                self.transcript.apply(&event);
                self.model.follow(&event);
                self.follow_context(&event);
                self.follow_goals(&event, cx);
            }
        }
        self.end_todos();
        self.open_reply = self.transcript.open_reply();
        let count = self.transcript.entries().len();
        if !is_same || count != shown || self.transcript.phase != Phase::Idle {
            self.shown = None;
            self.scroller.update(cx, |scroller, cx| scroller.reset(count, cx));
        }
        self.last_phase = (self.transcript.phase, self.transcript.lost.is_some());
        self.find_origin(cx);
        self.tick(cx);
        self.ask_limits(Why::Chosen, cx);
    }

    fn replace_rows(&mut self, page: Page, cx: &mut Context<Self>) {
        // Replies that stay keep their formatted text, so that they don't flicker.
        let mut formatted = HashMap::new();
        for entry in self.transcript.entries().iter().filter(|entry| Some(entry.key) != self.open_reply) {
            if let Item::Assistant(text) = &entry.item
                && let Some(reply) = self.replies.remove(&entry.key)
            {
                formatted.insert(text.clone(), reply);
            }
        }
        if let Some(returned) = &mut self.returned {
            returned.is_stored |=
                page.rows.iter().any(|row| transcript::is_submission(row, &returned.submission));
        }
        let is_first = self.transcript.entries().is_empty();
        self.transcript.replace(&page.rows);
        self.older = page.older.clone();
        self.shown = Some(page);
        self.open_reply = None;
        self.replies.clear();
        self.questions.clear();
        for entry in self.transcript.entries() {
            if let Item::Assistant(text) = &entry.item
                && let Some(reply) = formatted.remove(text)
            {
                self.replies.insert(entry.key, reply);
            }
        }
        if is_first {
            self.format_first(cx);
        }
        self.expanded.clear();
        let count = self.transcript.entries().len();
        self.scroller.update(cx, |scroller, cx| scroller.reset(count, cx));
        self.search_again(cx);
    }

    pub(super) fn page_params(&self, cursor: Option<&str>) -> Value {
        let mut params = newest_page(self.params(json!({})));
        if let Some(cursor) = cursor {
            params["cursor"] = cursor.into();
        }
        if self.finder.is_some() {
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
                        this.scroller.update(cx, |scroller, cx| {
                            scroller.prepend(count, cx);
                            // The space above it depends on the entry before.
                            scroller.remeasure_items(count..count + 1, cx);
                        });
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
                        Ok(page) => this.replace_rows(page, cx),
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
            last_seq = events.iter().map(|event| event.seq).fold(last_seq, u64::max);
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

pub(super) async fn read_page(gateway: &Gateway, params: Value) -> Result<Page> {
    let mut answer = gateway.call("session.transcript", params).await?;
    let rows = match answer["rows"].take() {
        Value::Array(rows) => rows,
        _ => Vec::new(),
    };
    Ok(Page { rows, older: answer["next_cursor"].as_str().map(str::to_owned) })
}
