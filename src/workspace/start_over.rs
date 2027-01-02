//! Starts over with an agent: its chat goes to the archive, and its tab is empty again, with what the user wrote there.

use super::{Workspace, agents::draft_key};
use crate::{
    agents::{
        AgentKey, Permanent,
        start_over::{self, Hermes, Outcome},
    },
    ago::user_zone,
    api::{Change, Session, Version},
    ask,
    chat::{
        ChatKey, ChatRef, ChatView, Status,
        resend::{Resends, Stage},
    },
    files::Copies,
    gateway::{Gateway, Subscription},
    ids::{ChatId, ProfileId},
};
use anyhow::Result;
use gpui::{App, BackgroundExecutor, Context, Entity, SharedString, Window};
use gpui_kit::component::WindowExt;
use jiff::Timestamp;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

/// How often the app looks whether the files are read that the user has just attached.
const READING: Duration = Duration::from_millis(100);

/// The connection to the Hermes of an agent.
struct Line {
    gateway: Arc<Gateway>,
    session: Session,
    profile: ProfileId,
    executor: BackgroundExecutor,
}

impl Hermes for Line {
    async fn call(&self, method: &'static str, params: Value) -> Result<Value> {
        self.gateway.call(method, params).await
    }

    async fn state(&self, chat: &ChatId) -> Result<Value> {
        // To ask is to follow, which ends with these two, unless a tab follows the chat too.
        let _asking = Subscription::ask(&self.gateway, chat, &self.profile);
        let params = json!({"session_id": chat, "profile": self.profile, "omit_messages": true});
        let state = self.gateway.call("session.resume", params).await?;
        drop(Subscription::new(&self.gateway, &state, &self.profile));
        Ok(state)
    }

    async fn version(&self, chat: &ChatId) -> Result<Result<Version, String>> {
        let (session, profile, chat) = (self.session.clone(), self.profile.clone(), chat.clone());
        self.executor.spawn(async move { session.run(|client| client.version(&profile, &chat)) }).await
    }

    async fn archive(&self, chat: &ChatId, version: &Version) -> Result<Change> {
        let (session, profile, chat) = (self.session.clone(), self.profile.clone(), chat.clone());
        let version = version.clone();
        let request = async move { session.run(|client| client.archive_at(&profile, &chat, &version)) };
        self.executor.spawn(request).await
    }

    async fn rename(&self, chat: &ChatId, title: &str) -> Result<Change> {
        let (session, profile, chat) = (self.session.clone(), self.profile.clone(), chat.clone());
        let title = title.to_owned();
        self.executor.spawn(async move { session.run(|client| client.rename(&profile, &chat, &title)) }).await
    }

    async fn title(&self, chat: &ChatId) -> Result<String> {
        let (session, profile, chat) = (self.session.clone(), self.profile.clone(), chat.clone());
        self.executor.spawn(async move { session.run(|client| client.title(&profile, &chat)) }).await
    }

    async fn pause(&self, pause: Duration) {
        self.executor.timer(pause).await;
    }
}

/// What the user is told if nothing was archived.
fn refusal(name: &str, outcome: Outcome) -> Option<String> {
    Some(match outcome {
        Outcome::Archived(_) => return None,
        Outcome::Busy => format!("{name} isn't done yet. Wait, or stop it first."),
        Outcome::Another => {
            format!("{name} doesn't have this chat any more, so nothing was archived. Look at it again.")
        }
        Outcome::Failed(why) => format!("Couldn't start over with {name}. {why}"),
        Outcome::Unclear => format!(
            "Hermes didn't say whether it archived the chat with {name}. It still seems to be there. Look at it \
             before you try again."
        ),
    })
}

impl Workspace {
    /// The chats in memory that are the one of this agent, and that Hermes has.
    fn views_of(&self, agent: &AgentKey, cx: &App) -> Vec<Entity<ChatView>> {
        let chats = self.tiles.read(cx).chats().into_iter().chain(self.kept.iter().cloned());
        let is_it = |chat: &Entity<ChatView>| {
            let chat = chat.read(cx);
            !chat.key.is_new() && chat.agent().as_ref() == Some(agent)
        };
        chats.filter(is_it).collect()
    }

    /// Whether the agent isn't done, as far as the app knows. Hermes is asked too, right before it archives.
    fn is_at_work(&self, agent: &AgentKey, cx: &App) -> bool {
        let is_busy = |status: Status| status > Status::Running;
        let is_going = |key: &ChatKey| Resends::of(key, cx).is_some_and(|copy| copy.stage == Stage::Going);
        self.sidebar.read(cx).sign(agent, cx).is_some_and(|sign| is_busy(sign.status))
            || self.views_of(agent, cx).iter().map(|chat| chat.read(cx)).any(|chat| {
                let is_sending = chat.is_sending() || chat.is_sending_edit(cx) || is_going(&chat.key);
                is_sending || chat.live_status().is_some_and(is_busy)
            })
    }

    fn tell(&self, text: String, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |sidebar, cx| sidebar.tell_user(text, cx));
    }

    /// Asks whether an agent shall go on without its chat so far.
    pub(super) fn ask_to_start_over(&self, agent: &AgentKey, window: &mut Window, cx: &mut Context<Self>) {
        let agents = self.agents.read(cx);
        let Some(chat) = agents.agent(agent).and_then(|agent| agent.chat()).cloned() else { return };
        let name = agents.name(agent);
        if self.is_at_work(agent, cx) {
            return self.tell(refusal(&name, Outcome::Busy).unwrap_or_default(), cx);
        }
        let mut text =
            format!("The chat so far moves to your archived chats. {name} keeps its memory and skills.");
        let views = self.views_of(agent, cx);
        let has = |does: fn(&ChatView) -> bool| views.iter().any(|chat| does(chat.read(cx)));
        if has(ChatView::is_using_computer) {
            text += &format!("\n\n{}", ask::what_ends(std::slice::from_ref(&name)));
        }
        if has(ChatView::is_asked_aside) {
            let lost = ask::what_is_not_answered(std::slice::from_ref(&name), "start over");
            text += &format!("\n\n{lost}");
        }
        let (this, agent) = (cx.weak_entity(), agent.clone());
        ask::confirm(format!("Start over with {name}?"), text, "Start over", window, cx, move |cx| {
            this.update(cx, |this, cx| this.start_over(&agent, chat.clone(), cx)).ok();
        });
    }

    /// Nothing changes here until Hermes has archived the chat, but nothing can be sent to it meanwhile.
    fn start_over(&mut self, agent: &AgentKey, chat: Permanent, cx: &mut Context<Self>) {
        let name = self.agents.read(cx).name(agent);
        // The question can be old.
        if self.is_at_work(agent, cx) {
            return self.tell(refusal(&name, Outcome::Busy).unwrap_or_default(), cx);
        }
        let Some((gateway, session)) = self.host(&agent.machine).and_then(|host| host.connection.clone())
        else {
            return self.tell(format!("Couldn't start over with {name}. Its machine isn't connected."), cx);
        };
        let (machine, profile) = (agent.machine.clone(), agent.profile.clone());
        let key = ChatKey { machine, profile: profile.clone(), id: chat.id.clone() };
        if !self.sidebar.update(cx, |sidebar, _| sidebar.set_leaving(&key, true)) {
            return;
        }
        self.hold(agent, true, cx);
        let (agent, window) = (agent.clone(), self.window);
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let hermes = Line { gateway, session, profile, executor };
            let outcome = start_over::archive(&hermes, &hermes.profile, &chat).await;
            // A file that is still being read goes into the empty tab too.
            let is_reading = |this: &Self, cx: &App| {
                this.views_of(&agent, cx).iter().any(|chat| chat.read(cx).is_attaching())
            };
            while matches!(outcome, Outcome::Archived(_)) && this.read_with(cx, is_reading).unwrap_or(false) {
                hermes.pause(READING).await;
            }
            let finish = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                this.sidebar.update(cx, |sidebar, _| sidebar.set_leaving(&key, false));
                let Outcome::Archived(id) = outcome else {
                    this.hold(&agent, false, cx);
                    this.tell(refusal(&name, outcome).unwrap_or_default(), cx);
                    return None;
                };
                let old = ChatKey { id, ..key };
                this.started_over(&agent, &old, &name, window, cx);
                Some(old)
            };
            let finished = window.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| finish(this, window, cx)).ok().flatten()
            });
            let Ok(Some(old)) = finished else { return };
            let today = Timestamp::now().to_zoned_datetime(user_zone()).date();
            let title = start_over::give_name(&hermes, &old.id, &name, today).await;
            this.update(cx, |this, cx| {
                if title.is_none() {
                    let text = format!(
                        "You started over with {name}, but its old chat got no name. It is in your archived chats."
                    );
                    this.tell(text, cx);
                }
                this.sidebar.update(cx, |sidebar, cx| {
                    if let Some(title) = title {
                        sidebar.renamed(&old, &title, cx);
                    }
                    sidebar.load_archived(cx);
                });
            })
            .ok();
        })
        .detach();
    }

    fn hold(&self, agent: &AgentKey, is_held: bool, cx: &mut Context<Self>) {
        for chat in self.views_of(agent, cx) {
            chat.update(cx, |chat, cx| chat.hold(is_held, cx));
        }
    }

    /// Hermes has archived the chat of an agent. It is like any other now, and what the user wrote stays with the agent.
    fn started_over(
        &mut self,
        agent: &AgentKey,
        old: &ChatKey,
        name: &SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.agents.update(cx, |agents, cx| agents.started_over(agent, cx));
        for today in self.todays_of(old, cx) {
            today.update(cx, |today, cx| today.lose_chat(cx));
        }
        let mut files = Vec::new();
        let views = self.views_of(agent, cx);
        self.kept.retain(|chat| !views.contains(chat));
        for chat in &views {
            files.extend(chat.update(cx, |chat, _| chat.take_kept_files()));
            self.leave(chat, cx);
        }
        if let Some(draft) = self.drafts.remove(&draft_key(agent)) {
            let (words, rest) = draft.split();
            for (key, draft) in [(draft_key(agent), words), (old.clone(), rest)] {
                if !draft.is_empty() {
                    self.drafts.insert(key, draft);
                }
            }
        }
        let open = self.tiles.read(cx).chats();
        let may_focus = !self.is_covered(cx) && !window.has_active_dialog(cx);
        for chat in views.into_iter().filter(|chat| open.contains(chat)) {
            let key = ChatKey { id: ChatId::default(), ..old.clone() };
            let new = ChatRef { key, title: name.clone() };
            let new = self.new_chat(new, Some(agent.clone()), window, cx);
            new.update(cx, |new, cx| new.go_on_with(std::mem::take(&mut files), window, cx));
            self.tiles.update(cx, |tiles, cx| tiles.swap(&chat.into(), new.into(), may_focus, window, cx));
        }
        self.ahead.retain(|ahead| ahead.key != *old);
        Copies::chat_left(old, cx);
        self.sidebar.update(cx, |sidebar, cx| sidebar.load_archived(cx));
        self.chats_changed(&old.machine, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_why_nothing_was_archived() {
        let said = |outcome| refusal("Moss", outcome).unwrap_or_default();
        assert_eq!(refusal("Moss", Outcome::Archived("a".into())), None);
        assert_eq!(said(Outcome::Busy), "Moss isn't done yet. Wait, or stop it first.");
        assert_eq!(said(Outcome::Failed("Why.".into())), "Couldn't start over with Moss. Why.");
        assert!(said(Outcome::Unclear).contains("before you try again"));
        assert!(said(Outcome::Another).contains("nothing was archived"));
    }
}
