//! The tabs Today: one for each chat at most, and what each of them has to know of its chat.

use super::Workspace;
use crate::{
    agents::{AgentKey, Talk},
    chat::ChatKey,
    today::{Today, TodayEvent, chat::OfChat},
};
use gpui::{App, Context, Entity, SharedString, Window, prelude::*};

impl Workspace {
    fn today_event(
        &mut self,
        _: &Entity<Today>,
        event: &TodayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TodayEvent::OpenChat(chat) => self.open_from_page(chat, window, cx),
            TodayEvent::AskAboutTask(task) => self.ask_about_task(task, None, window, cx),
            TodayEvent::Changed => {
                // Its tab can have another title.
                self.tiles.update(cx, |_, cx| cx.notify());
                self.save_chats(cx);
            }
        }
    }

    pub(super) fn new_today(
        &mut self,
        of: OfChat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Today> {
        let kanban = self.kanban.clone();
        let today = cx.new(|cx| Today::new(of, kanban, cx));
        cx.subscribe_in(&today, window, Self::today_event).detach();
        today
    }

    /// Shows the tasks that a chat has handed out, at its side if it is open.
    pub(super) fn open_today(&mut self, chat: &ChatKey, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(cx);
        let mut of =
            OfChat::new(chat.machine.clone(), chat.profile.clone(), chat.id.clone(), "Untitled".into());
        let open = self.find(chat, cx);
        if let Some(open) = &open {
            of.title = open.read(cx).title().clone();
        }
        if let Some((title, ids)) = self.sidebar.read(cx).same_chat(&of.machine, &of.ids) {
            of.title = title;
            of.learn(ids);
        }
        if let Some((agent, name)) = self.agent_of(chat, cx) {
            (of.is_agent, of.title) = (true, name);
            if let Talk::Chat(chat) = self.talk_of(&agent, cx) {
                of.learn([chat.owner.clone(), chat.id]);
                // It stays the same when Hermes compresses the chat.
                of.first = chat.owner;
            }
        }
        let known = self.tiles.read(cx).todays().into_iter().find(|it| it.read(cx).of().is_same(&of));
        let is_new = known.is_none();
        let today = known.unwrap_or_else(|| self.new_today(of, window, cx));
        if let Some(open) = open.filter(|_| is_new) {
            self.tiles.update(cx, |tiles, cx| tiles.show(&open.into(), window, cx));
        }
        self.tiles.update(cx, |tiles, cx| tiles.open_page(today.into(), window, cx));
        self.update_todays(cx);
    }

    /// The tabs of this chat, whatever id it had when they were opened.
    pub(super) fn todays_of(&self, chat: &ChatKey, cx: &App) -> Vec<Entity<Today>> {
        let todays = self.tiles.read(cx).todays().into_iter();
        todays.filter(|it| it.read(cx).of().has(&chat.machine, &chat.id)).collect()
    }

    /// Takes over what the list and the agents say of the chats: their names, and the ids that they have by now.
    pub(super) fn update_todays(&self, cx: &mut Context<Self>) {
        for today in self.tiles.read(cx).todays() {
            let of = today.read(cx).of();
            let key = AgentKey { machine: of.machine.clone(), profile: of.profile.clone() };
            let is_agent = of.is_agent;
            let (same, agents) =
                (self.sidebar.read(cx).same_chat(&of.machine, &of.ids), self.agents.read(cx));
            if !is_agent {
                if let Some((title, ids)) = same {
                    today.update(cx, |today, cx| today.learn(title, ids, cx));
                }
                continue;
            }
            let Some(Talk::Chat(chat)) = agents.agent(&key).map(|agent| &agent.talk) else { continue };
            let ids = [chat.owner.clone(), chat.id.clone()];
            let is_same = ids.iter().any(|id| of.ids.contains(id));
            let name = agents.name(&key);
            today.update(cx, |today, cx| match is_same {
                true => today.learn(name, ids.into(), cx),
                // The agent has another one now.
                false => today.lose_chat(cx),
            });
        }
    }

    pub(super) fn remove_todays_of(
        &mut self,
        machine: &SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for today in self.tiles.read(cx).todays() {
            if today.read(cx).of().machine == *machine {
                self.tiles.update(cx, |tiles, cx| tiles.remove(&today.into(), window, cx));
            }
        }
    }
}
