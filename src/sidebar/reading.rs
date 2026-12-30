//! Follows which chats the user reads, and tells Hermes about it. What it is told, and when, is in `Reads`.

use super::{
    Notice, Row, Sidebar, SidebarEvent,
    reads::{Answer, Facts, Next, Place},
    reason,
};
use crate::{
    api::{Chat, Client, HAS_NEWS, Session},
    chat::{ChatKey, ChatRef, Status},
    ids::{ChatId, ProfileId},
    seen::Reading,
    store,
    transcript::Event,
};
use gpui::{AppContext, Context, SharedString, Task};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

/// How many older chats are read again one by one. For more, the whole list is shorter.
const MAX_OLDER: usize = 20;

impl Sidebar {
    pub(super) fn save_seen(&mut self) {
        if let Some(seen) = self.reads.changed() {
            store::save_seen(seen);
        }
    }

    /// A chat of the list, or of an agent once it is known whether it was read.
    fn readable(&self, key: &ChatKey) -> Option<&Row> {
        let own = self.permanent.rows.iter().filter(|row| row.updated_at.is_some());
        self.rows.iter().chain(own).find(|row| row.key == *key)
    }

    fn facts(&self, key: &ChatKey) -> Option<Facts> {
        let row = self.readable(key)?;
        let source = self.sources.iter().find(|source| source.id == key.machine)?;
        let is_busy = source.status(row) > Status::Running;
        Some(Facts { updated_at: row.updated_at.unwrap_or(0.), reading: row.reading, is_busy })
    }

    /// Takes over which chats are in the tiles, and which of them the user really sees now.
    pub fn set_in_view(&mut self, in_view: Vec<ChatKey>, on_screen: Vec<ChatKey>, cx: &mut Context<Self>) {
        if self.in_view == in_view && self.on_screen == on_screen {
            return;
        }
        let was_in_view = std::mem::replace(&mut self.in_view, in_view);
        let was_on_screen = std::mem::replace(&mut self.on_screen, on_screen);
        for key in was_on_screen.iter().filter(|key| !key.is_new() && !self.on_screen.contains(key)) {
            let source = self.sources.iter().find(|source| source.id == key.machine);
            let is_next = source.is_some_and(|source| source.is_updating);
            let is_behind = is_next || source.is_some_and(|source| source.is_loading || source.asking > 0);
            let is_open = self.in_view.contains(key);
            self.reads.left(key, self.facts(key), is_open, is_behind, is_next, Instant::now());
        }
        for key in was_in_view.iter().filter(|key| !self.in_view.contains(key)) {
            self.reads.closed(key);
        }
        // Without a list, nobody knows yet whether a chat of the last time is marked.
        for key in self.in_view.iter().filter(|key| !was_in_view.contains(key)) {
            if self.facts(key).is_some() {
                self.reads.opened(key);
            }
        }
        for key in self.on_screen.iter().filter(|key| !was_on_screen.contains(key)) {
            if let Some(facts) = self.facts(key) {
                self.reads.shown(key, facts);
            }
        }
        self.save_seen();
        self.tell(cx);
        cx.notify();
    }

    /// The user opened a chat or wrote in it. It may be on the screen already, where only a mark as unread changes.
    pub fn opened(&mut self, key: &ChatKey, cx: &mut Context<Self>) {
        let Some(facts) = self.facts(key) else { return };
        self.reads.opened(key);
        if self.on_screen.contains(key) {
            self.reads.shown(key, facts);
            self.save_seen();
            self.tell(cx);
            cx.notify();
        }
    }

    pub fn is_in_view(&self, key: &ChatKey) -> bool {
        self.in_view.contains(key)
    }

    pub fn is_on_screen(&self, key: &ChatKey) -> bool {
        self.on_screen.contains(key)
    }

    /// Whether Hermes learns from here that the user read the chat.
    pub fn is_telling(&self, key: &ChatKey) -> bool {
        self.reads.is_telling(key)
    }

    /// Takes over whether there is a connection. What happened before it can be missing in the list.
    pub(super) fn connection_changed(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        if self.source(id).is_some_and(|source| source.gateway.is_some()) {
            self.reads.connected(id, Instant::now());
            self.update_soon(id, cx);
        } else {
            self.reads.disconnected(id);
        }
    }

    /// Something came for these chats. Who left them meanwhile hasn't seen it.
    pub fn heard(&mut self, id: &SharedString, events: &[Event]) {
        for event in events.iter().filter(|event| event.kind.starts_with("message.")) {
            self.reads.heard(id, &event.session_id);
        }
    }

    /// What happens in front of the user is no news later.
    pub(super) fn watch(&mut self, id: &SharedString, asked_at: Instant, cx: &mut Context<Self>) {
        self.reads.listed(id, asked_at);
        for key in self.on_screen.iter().filter(|key| key.machine == *id && !key.is_new()) {
            if let Some(facts) = self.facts(key) {
                self.reads.watched(key, facts);
            }
        }
        for key in self.reads.just_left(id) {
            self.reads.listed_after(&key, self.facts(&key), asked_at);
        }
        self.update_hits();
        self.save_seen();
        self.tell(cx);
    }

    /// A search doesn't say whether a chat was read, but the list does.
    pub(super) fn update_hits(&mut self) {
        if self.hits.is_empty() {
            return;
        }
        let readings: HashMap<_, _> = self.rows.iter().map(|row| (&row.key, row.reading)).collect();
        for hit in &mut self.hits {
            hit.reading = readings.get(&hit.key).copied().unwrap_or_default();
        }
    }

    /// Tells Hermes what the user read, as far as that is due.
    pub(super) fn tell(&mut self, cx: &mut Context<Self>) {
        self.telling = Task::ready(());
        if self.reads.untold().next().is_none() {
            return;
        }
        let places: HashMap<_, _> = {
            let place = |key: &ChatKey| {
                let is_on_screen = self.on_screen.contains(key);
                Some((key.clone(), Place { facts: self.facts(key)?, is_on_screen }))
            };
            self.reads.untold().filter_map(place).collect()
        };
        let now = Instant::now();
        let (due, wait) = self.reads.due(now, |key| places.get(key).copied());
        for key in due {
            if self.leaving.contains(&key) {
                // Hermes refuses to delete a chat that changes meanwhile.
                continue;
            }
            self.reads.tell_read(&key, places[&key].facts.updated_at, now);
            self.send(key, false, None, cx);
        }
        if let Some(wait) = wait {
            self.telling = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                // The task must not end itself.
                cx.update(|cx| cx.defer(move |cx| _ = this.update(cx, |this, cx| this.tell(cx)).ok()));
            });
        }
    }

    /// Whether the chat is unread, if Hermes can be told something else.
    pub fn can_mark(&self, key: &ChatKey) -> Option<bool> {
        let row = self.readable(key)?;
        (row.reading != Reading::Unknown).then(|| self.is_missed(row))
    }

    pub(super) fn is_marking(&self, key: &ChatKey) -> bool {
        self.reads.is_marking(key)
    }

    /// The user marks a chat, which shows at once.
    pub fn mark_chat(&mut self, chat: ChatRef, is_unread: bool, cx: &mut Context<Self>) {
        self.notice = None;
        cx.notify();
        let has_session = self.source(&chat.key.machine).is_some_and(|source| source.session.is_some());
        let Some(facts) = self.facts(&chat.key).filter(|_| has_session) else { return };
        let is_in_view = self.in_view.contains(&chat.key);
        let (reading, is_now) = self.reads.mark(&chat.key, is_unread, facts, is_in_view, Instant::now());
        self.set_reading(&chat.key, reading);
        self.save_seen();
        if is_now {
            self.send(chat.key, is_unread, Some(chat.title), cx);
        } else {
            self.wanted.insert(chat.key, chat.title);
        }
    }

    fn set_reading(&mut self, key: &ChatKey, reading: Reading) {
        let rows = self.rows.iter_mut().chain(&mut self.hits).chain(&mut self.permanent.rows);
        rows.filter(|row| row.key == *key).for_each(|row| row.reading = reading);
    }

    /// Tells Hermes that a chat is read or not. There is a title if the user wants it, and learns of a failure.
    fn send(&mut self, key: ChatKey, is_unread: bool, title: Option<SharedString>, cx: &mut Context<Self>) {
        let session = self.source(&key.machine).and_then(|source| source.session.clone());
        let seen = self.facts(&key).map(|facts| (facts.updated_at, facts.reading == Reading::Unread));
        cx.spawn(async move |this, cx| {
            let result = match session {
                Some(session) => {
                    let key = key.clone();
                    let mark = move |client: &Client| client.mark(&key.profile, &key.id, is_unread, seen);
                    cx.background_spawn(async move { session.run(mark) }).await
                }
                None => Err(anyhow::anyhow!("There is no connection.")),
            };
            this.update(cx, |this, cx| this.sent(key, is_unread, title, result, cx)).ok();
        })
        .detach();
    }

    fn sent(
        &mut self,
        key: ChatKey,
        is_unread: bool,
        title: Option<SharedString>,
        result: anyhow::Result<Result<(), String>>,
        cx: &mut Context<Self>,
    ) {
        let (answer, problem) = match result {
            Ok(Ok(())) => (Answer::Done, String::new()),
            Ok(Err(refusal)) if refusal == HAS_NEWS => {
                // The list will say what it is.
                self.update_soon(&key.machine, cx);
                (Answer::Outdated, reason(&refusal))
            }
            Ok(Err(refusal)) if is_temporary(&refusal) => (Answer::Failed, reason(&refusal)),
            Ok(Err(refusal)) => (Answer::Refused, reason(&refusal)),
            Err(error) => (Answer::Failed, error.to_string()),
        };
        if answer == Answer::Done {
            cx.emit(SidebarEvent::Marked { key: key.clone(), is_unread });
        }
        match self.reads.answered(&key, answer, Instant::now()) {
            Next::Nothing => {}
            Next::Tell { is_unread } => {
                let title = self.wanted.remove(&key);
                self.send(key, is_unread, title, cx);
            }
            Next::Undo(reading) => {
                self.set_reading(&key, reading);
                let state = if is_unread { "unread" } else { "read" };
                let title = title.unwrap_or_default();
                let text = format!("Couldn't mark “{title}” as {state}. {problem}");
                self.notice = Some(Notice::Failed(text.into()));
            }
        }
        self.save_seen();
        self.tell(cx);
        cx.notify();
    }

    /// Hermes says that chats of a machine changed, and maybe which.
    pub fn changed(&mut self, id: &SharedString, payload: &Value) {
        if let Some(source) = self.source(id) {
            source.changed.extend(changed_chats(payload));
        }
    }

    /// Reads whether older chats were read, which changed but aren't among the most recent ones.
    pub(super) fn read_older(
        &mut self,
        id: &SharedString,
        session: Session,
        mut changed: HashSet<(ProfileId, ChatId)>,
        recent: &[Chat],
        cx: &mut Context<Self>,
    ) {
        for chat in recent {
            changed.remove(&(chat.profile(), chat.id.clone()));
        }
        if changed.is_empty() {
            return;
        }
        // Hermes can name each of the ids that a chat had.
        let is_named = |row: &&Row| {
            let is_it =
                |(profile, chat): &(ProfileId, ChatId)| *profile == row.key.profile && row.has_id(chat);
            row.key.machine == *id && changed.iter().any(is_it)
        };
        let own: Vec<_> = self.permanent.rows.iter().filter(is_named).map(|row| row.key.clone()).collect();
        if !own.is_empty() {
            self.read_these(id, session.clone(), own, cx);
        }
        // Most others are subagents and runs of routines.
        let is_changed = |row: &&Row| {
            row.key.machine == *id && changed.contains(&(row.key.profile.clone(), row.key.id.clone()))
        };
        let keys: Vec<_> = self.rows.iter().filter(is_changed).map(|row| row.key.clone()).collect();
        if keys.is_empty() {
            return;
        }
        if keys.len() <= MAX_OLDER {
            return self.read_these(id, session, keys, cx);
        }
        let (id, asked_at) = (id.clone(), Instant::now());
        cx.spawn(async move |this, cx| {
            let chats = cx.background_spawn(async move { session.run(|client| client.chats()) }).await;
            let Ok(list) = chats else { return };
            this.update(cx, |this, cx| {
                if this.source(&id).is_some() {
                    let rows = list.chats.iter().map(|chat| Row::new(&id, chat)).collect();
                    this.merge(&id, rows, asked_at, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Reads one by one when these chats changed and whether they were read.
    pub(super) fn read_these(
        &mut self,
        id: &SharedString,
        session: Session,
        keys: Vec<ChatKey>,
        cx: &mut Context<Self>,
    ) {
        let (id, asked_at) = (id.clone(), Instant::now());
        cx.spawn(async move |this, cx| {
            let asked = keys.clone();
            let reading = cx.background_spawn(async move {
                let read = |key: ChatKey| {
                    let answer = session.run(|client| client.reading(&key.profile, &key.id)).ok()?;
                    Some((key, answer))
                };
                asked.into_iter().filter_map(read).collect::<Vec<_>>()
            });
            let readings = reading.await;
            this.update(cx, |this, cx| {
                this.take_readings(&id, readings, asked_at, cx);
                this.permanent.asked(&keys);
            })
            .ok();
        })
        .detach();
    }

    fn take_readings(
        &mut self,
        id: &SharedString,
        readings: Vec<(ChatKey, (Option<f64>, Reading))>,
        asked_at: Instant,
        cx: &mut Context<Self>,
    ) {
        for (key, (updated_at, reading)) in readings {
            // Without the time, it is an older Hermes, which says too little.
            let Some(updated_at) = updated_at else { continue };
            let reading = self.reads.correct(&key, reading, asked_at);
            let rows = self.rows.iter_mut().chain(&mut self.permanent.rows);
            for row in rows.filter(|row| row.key == key) {
                row.updated_at = Some(updated_at);
                // The new part of a compressed chat doesn't know what the list does, and nothing resets it.
                if reading != Reading::Untracked {
                    row.reading = reading;
                }
            }
        }
        self.watch(id, asked_at, cx);
        super::sort(&mut self.rows);
        self.find(cx);
    }
}

/// The profiles and ids of the chats that `sessions.changed` names. An older Hermes names none.
fn changed_chats(payload: &Value) -> Vec<(ProfileId, ChatId)> {
    let changes = payload["changes"].as_array().into_iter().flatten();
    let chats = changes.filter_map(|change| {
        let profile = ProfileId::new(change["profile"].as_str()?);
        let ids = change["session_ids"].as_array()?.iter().filter_map(Value::as_str);
        Some(ids.map(move |id| (profile.clone(), ChatId::new(id))))
    });
    chats.flatten().collect()
}

/// Whether Hermes may take the same later.
fn is_temporary(refusal: &str) -> bool {
    let reasons = ["revision_conflict", "stale_generation", "session_busy", "runtime_draining"];
    reasons.contains(&refusal) || refusal == "storage_unavailable" || refusal.starts_with("error 5")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_the_chats_that_changed() {
        let payload = json!({"profiles": ["work"], "changes": [
            {"profile": "work", "seq": 1, "full_refresh": false, "session_ids": ["a", "b"], "deleted_ids": ["c"]},
            {"profile": "home", "seq": 2, "full_refresh": true},
            {"session_ids": ["d"]},
        ]});
        assert_eq!(changed_chats(&payload), [("work".into(), "a".into()), ("work".into(), "b".into())]);
        assert_eq!(changed_chats(&json!({})), []);
        assert_eq!(changed_chats(&Value::Null), []);
    }

    #[test]
    fn knows_which_refusal_can_pass() {
        assert!(is_temporary("storage_unavailable") && is_temporary("error 502"));
        assert!(
            !is_temporary("permission_denied") && !is_temporary("not_found") && !is_temporary("error 400")
        );
    }
}
