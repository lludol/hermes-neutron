//! The permanent chats of the agents in the tabs, and the pinned agents at the top of the rail.

use super::{Workspace, rail::Section};
use crate::{
    agents::{AgentKey, Agents, AgentsEvent, Faces, Pinned, TITLE, Talk, add_pin_items},
    chat::{ChatKey, ChatRef, ChatView},
    ids::ChatId,
    sidebar::{ROW_HEIGHT, add_start_over_item, add_today_item_of},
    theme::{Theme, around_dot, status_dot},
    transcript::Event,
};
use gpui::{App, Context, Div, Entity, MouseButton, SharedString, Stateful, Window, div, prelude::*, rems};
use gpui_kit::component::{WindowExt, menu::ContextMenuExt, tooltip::Tooltip};

/// Names the draft for an agent, whatever id its chat has, and also before there is one.
pub(super) fn draft_key(agent: &AgentKey) -> ChatKey {
    ChatKey { machine: agent.machine.clone(), profile: agent.profile.clone(), id: ChatId::new(TITLE) }
}

/// Where the text of a chat is kept while that isn't open.
pub(super) fn draft_of(chat: &ChatView) -> ChatKey {
    chat.agent().map_or_else(|| chat.key.clone(), |agent| draft_key(&agent))
}

/// Whether this is the chat that `wanted` names. The empty chat of an agent isn't the same as a new one.
pub(super) fn is_same(chat: &ChatView, wanted: &ChatKey, agent: Option<&AgentKey>) -> bool {
    match agent {
        Some(agent) => chat.agent().as_ref() == Some(agent),
        None => chat.key == *wanted && !(wanted.is_new() && chat.is_permanent()),
    }
}

impl Workspace {
    pub(super) fn agents_event(
        &mut self,
        _: &Entity<Agents>,
        event: &AgentsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let AgentsEvent::Open(agent) = event;
        self.open_agent(agent, window, cx);
    }

    /// Shows the chat of an agent. If it has none yet, there is an empty tab, and only the first message makes it.
    pub(super) fn open_agent(&mut self, agent: &AgentKey, window: &mut Window, cx: &mut Context<Self>) {
        let agents = self.agents.read(cx);
        let id = agents.agent(agent).and_then(|it| it.chat()).map(|chat| chat.id.clone());
        let title = agents.name(agent);
        let (machine, profile) = (agent.machine.clone(), agent.profile.clone());
        let key = ChatKey { machine, profile, id: id.unwrap_or_default() };
        self.show_chat(&ChatRef { key, title }, Some(agent.clone()), window, cx);
    }

    /// Takes over what Hermes says about the agents: their names, and which chats are theirs now.
    pub(super) fn agents_changed(&mut self, cx: &mut Context<Self>) {
        let mut has_changed = false;
        let open = self.tiles.read(cx).chats();
        for chat in open.iter().chain(&self.kept) {
            let agents = self.agents.read(cx);
            let Some(agent) = chat.read(cx).agent().or_else(|| agents.agent_of(&chat.read(cx).key)) else {
                continue;
            };
            let Some(known) = agents.agent(&agent) else { continue };
            let (name, talk) = (known.name.clone(), known.talk.clone());
            let before =
                (chat.read(cx).key.clone(), chat.read(cx).title().clone(), chat.read(cx).is_permanent());
            chat.update(cx, |chat, cx| chat.set_permanent(name, &talk, cx));
            let chat = chat.read(cx);
            has_changed |= before != (chat.key.clone(), chat.title().clone(), chat.is_permanent());
        }
        self.update_todays(cx);
        if has_changed {
            self.tiles.update(cx, |_, cx| cx.notify());
            self.mark_active(cx);
            self.save_chats(cx);
        }
        self.count(cx);
    }

    /// Something was said in the permanent chat of an agent, so its row is old.
    pub(super) fn agents_heard(&self, id: &SharedString, events: &[Event], cx: &mut Context<Self>) {
        self.agents.update(cx, |agents, cx| {
            let is_over = |event: &Event| matches!(&*event.kind, "message.complete" | "error");
            if events.iter().any(|event| is_over(event) && agents.has_chat(id, &event.session_id)) {
                agents.outdate(id);
            }
            for event in events.iter().filter(|event| event.kind == "sessions.changed") {
                agents.sessions_changed(id, &event.payload, cx);
            }
        });
    }

    /// The pinned agents, with a line below them. If there isn't enough space, only they scroll.
    pub(super) fn pinned_agents(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        if self.pinned.is_empty() {
            return None;
        }
        let photos = self.pinned.iter().map(|pin| self.pinned_agent(pin, theme, cx)).collect::<Vec<_>>();
        let photos = div()
            .id("pinned-agents")
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .w_full()
            // At least one of them can always be seen.
            .min_h(ROW_HEIGHT)
            .overflow_y_scroll()
            .children(photos);
        let line = div().flex_none().w(rems(1.5)).h(gpui::px(1.)).bg(theme.border);
        Some(div().flex().flex_col().items_center().gap_3().w_full().min_h_0().child(photos).child(line))
    }

    fn pinned_agent(&self, pin: &Pinned, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let agents = self.agents.read(cx);
        let is_active = !self.is_covered(cx) && agents.selected() == Some(&pin.key);
        let has_menu = agents.has_menu(&pin.key);
        let dot = pin.has_dot.then(|| {
            let dot = status_dot(if pin.needs_user { theme.warning } else { theme.success });
            // The color behind it keeps it apart from the photo.
            around_dot(dot, theme.panel).absolute().top_0().right_0()
        });
        let (name, key) = (pin.name.clone(), pin.key.clone());
        let (opened, pressed, entity) = (key.clone(), key.clone(), self.agents.clone());
        let sidebar = self.sidebar.downgrade();
        let photo = Faces::draw(&pin.key, &pin.name, rems(1.75), theme, cx);
        let item: Stateful<Div> = div()
            .id(SharedString::from(format!("pin-{}/{}", key.machine, key.profile)))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(ROW_HEIGHT)
            .rounded_md()
            .cursor_pointer();
        item.map(|item| match is_active {
            true => item.bg(theme.accent.opacity(0.14)),
            false => item.hover(|style| style.bg(theme.hover)),
        })
        .when(!has_menu, |item| item.tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx)))
        .on_hover(cx.listener(|this, is_hovered: &bool, _, cx| {
            if *is_hovered {
                this.agents.update(cx, |agents, cx| agents.close_menu(cx));
            }
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _, _, cx| {
                this.agents.update(cx, |agents, cx| agents.open_menu(&pressed, cx));
            }),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            if !window.has_active_dialog(cx) {
                this.open_agent(&opened, window, cx);
            }
        }))
        .child(photo.when(!pin.is_connected, |photo| photo.opacity(0.4)))
        .children(dot)
        .context_menu(move |menu, _, cx| {
            let menu = add_pin_items(menu, &entity, &key, true, cx);
            let menu = add_today_item_of(menu, &sidebar, &key, cx);
            add_start_over_item(menu, &sidebar, &key, cx)
        })
    }

    /// Takes over what the rail shows of the pinned agents.
    pub(super) fn update_pins(&mut self, cx: &mut Context<Self>) {
        let agents = self.agents.read(cx);
        let state = (agents.pinned(cx), agents.selected().cloned(), agents.menu().cloned());
        if (&self.pinned, &self.pin_state) != (&state.0, &(state.1.clone(), state.2.clone())) {
            (self.pinned, self.pin_state) = (state.0, (state.1, state.2));
            cx.notify();
        }
    }

    /// The chat of an agent that a chat turns out to be, and how that is called.
    pub(super) fn agent_of(&self, chat: &ChatKey, cx: &App) -> Option<(AgentKey, SharedString)> {
        let agents = self.agents.read(cx);
        agents.agent_of(chat).map(|agent| (agent.clone(), agents.name(&agent)))
    }

    /// What Hermes says of the chat of this agent.
    pub(super) fn talk_of(&self, agent: &AgentKey, cx: &App) -> Talk {
        self.agents.read(cx).agent(agent).map_or(Talk::Unknown, |agent| agent.talk.clone())
    }

    pub(super) fn is_listing_agents(&self, cx: &App) -> bool {
        self.listed(cx) == Some(Section::Agents)
    }
}
