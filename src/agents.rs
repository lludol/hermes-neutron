//! The agents of all machines. An agent is a profile with one permanent chat, and that is all that the list has of it.
//!
//! Hermes doesn't say when such a chat changes, so it is asked again from time to time, but only while the user can see
//! the answer. It answers that question and others in their order, so it has a connection of its own for this.

mod face;
mod find;
mod pins;
mod roster;
pub mod start_over;

pub use face::{Faces, color};
pub use find::find_or_make;
pub use pins::Pins;
pub use roster::{Agent, Permanent, TITLE, Talk};

use crate::{
    ago::{ago, now},
    api::Session,
    chat::{ChatKey, ChatRef, Line, Status},
    gateway::{Refusal, is_unknown},
    ids::{ChatId, ProfileId},
    picture::Picture,
    sidebar::{Sidebar, Sign, add_read_item, add_start_over_item, add_today_item_of},
    store,
    theme::{BAR_HEIGHT, Theme, status_dot, title_tooltip},
    transcript::{list, string},
};
use anyhow::Result;
use async_channel::{Receiver, Sender};
use async_io::Timer;
use base64::{Engine, prelude::BASE64_STANDARD};
use face::Face;
use futures::{FutureExt, pin_mut, select_biased};
use gpui::{
    Anchor, AsyncApp, Context, Div, Entity, EventEmitter, FontWeight, MouseButton, Rems, RenderImage,
    SharedString, Task, UniformListScrollHandle, WeakEntity, Window, div, prelude::*, rems, uniform_list,
};
use gpui_kit::component::{
    IconName, Sizable,
    button::{Button, ButtonVariants},
    menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
};
use roster::{order, profile_of};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

/// How long after an answer Hermes is asked again, while the user sees the agents.
const PAUSE: Duration = Duration::from_secs(15);

/// The pauses before Hermes is asked again after a failure, as long as nothing is known of its agents.
const RETRIES: [u64; 3] = [2, 10, 60];

/// A turn ends with several events at once.
const UPDATE_DELAY: Duration = Duration::from_millis(500);

/// How often the times are drawn again.
const TICK: Duration = Duration::from_secs(30);

/// The photo and two lines.
const ROW_HEIGHT: Rems = rems(3.5);

const PHOTO: Rems = rems(2.5);

/// An agent of a machine.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AgentKey {
    pub machine: SharedString,
    pub profile: ProfileId,
}

pub enum AgentsEvent {
    /// The user wants to see the permanent chat of this agent.
    Open(AgentKey),
}

/// Why the question for a machine wakes up.
enum Wake {
    /// Something has changed.
    Ask,
    /// The user sees the agents now, or doesn't any more.
    Look,
}

struct Machine {
    id: SharedString,
    is_connected: bool,
    /// They stay while the connection is lost.
    agents: Vec<Agent>,
    /// Whether its Hermes knows permanent chats, once that is known.
    has_agents: Option<bool>,
    /// Why the last question failed. The agents are older then.
    error: Option<SharedString>,
    /// The photos, with what they were asked for with. Without a photo, Hermes had none.
    photos: HashMap<ProfileId, (SharedString, Option<Arc<RenderImage>>)>,
    /// Something changed in the chats of these agents.
    outdated: Vec<ProfileId>,
    /// When these agents lost their chat to the archive. What Hermes was asked before can still have it.
    started_over: HashMap<ProfileId, Instant>,
    wake: Sender<Wake>,
    asking: Task<()>,
}

/// What the list shows of an agent.
#[derive(Clone, PartialEq)]
struct Row {
    key: AgentKey,
    name: SharedString,
    /// The name of its machine, if there are several.
    machine: Option<SharedString>,
    text: SharedString,
    sign: Option<Sign>,
    updated_at: Option<f64>,
    chat: Option<ChatRef>,
}

impl Row {
    fn new(agent: &Agent, key: AgentKey, machine: Option<SharedString>, sign: Option<Sign>) -> Self {
        let times = [agent.chat().and_then(|chat| chat.updated_at), sign.and_then(|it| it.updated_at)];
        let chat = agent.chat().map(|chat| {
            let (machine, profile) = (key.machine.clone(), key.profile.clone());
            ChatRef { key: ChatKey { machine, profile, id: chat.id.clone() }, title: agent.name.clone() }
        });
        Self {
            name: agent.name.clone(),
            machine,
            text: match &agent.talk {
                Talk::Unknown => SharedString::default(),
                Talk::None => "No messages yet".into(),
                Talk::Chat(chat) => chat.preview.clone(),
            },
            sign,
            updated_at: times.into_iter().flatten().reduce(f64::max),
            chat,
            key,
        }
    }

    /// What stands in the place of the time.
    fn state(&self) -> Option<&'static str> {
        let sign = self.sign?;
        match sign.status {
            Status::Working => Some("Working"),
            Status::Waiting => Some("Needs you"),
            Status::Running => Some("Running"),
            Status::Idle => sign.stopped,
        }
    }
}

fn sort(rows: &mut [Row]) {
    rows.sort_by(|one, other| order((one.updated_at, &one.name), (other.updated_at, &other.name)));
}

/// What the bar at the left shows of a pinned agent.
#[derive(Clone, PartialEq)]
pub struct Pinned {
    pub key: AgentKey,
    pub name: SharedString,
    pub is_connected: bool,
    pub needs_user: bool,
    pub has_dot: bool,
}

pub struct Agents {
    /// It knows which profiles are shown, and what goes on in the chats.
    sidebar: Entity<Sidebar>,
    machines: Vec<Machine>,
    /// The agents of all machines, the one with the last message first.
    rows: Vec<Row>,
    pins: Pins,
    /// The agent whose chat is the shown tab.
    selected: Option<AgentKey>,
    /// The agent whose menu was opened last. Its tooltip would cover the menu.
    menu: Option<AgentKey>,
    is_listed: bool,
    is_active: bool,
    scroll: UniformListScrollHandle,
}

impl EventEmitter<AgentsEvent> for Agents {}

impl Agents {
    pub fn new(sidebar: Entity<Sidebar>, cx: &mut Context<Self>) -> Self {
        cx.observe(&sidebar, |this, _, cx| {
            this.arrange(cx);
            this.ask_after_turns(cx);
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
        .detach();
        Self {
            sidebar,
            machines: Vec::new(),
            rows: Vec::new(),
            pins: store::pinned_agents(),
            selected: None,
            menu: None,
            is_listed: false,
            is_active: true,
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// Whether any Hermes that is connected knows permanent chats. If the page `is_open`, it stays while a connection is
    /// lost.
    pub fn is_available(&self, is_open: bool) -> bool {
        self.machines.iter().any(|it| it.has_agents == Some(true) && (is_open || it.is_connected))
    }

    /// How many agents have the dot for something new.
    pub fn unread(&self) -> usize {
        self.rows.iter().filter(|row| row.sign.is_some_and(|sign| sign.has_dot())).count()
    }

    fn machine(&self, id: &SharedString) -> Option<&Machine> {
        self.machines.iter().find(|machine| machine.id == *id)
    }

    fn machine_mut(&mut self, id: &SharedString) -> Option<&mut Machine> {
        self.machines.iter_mut().find(|machine| machine.id == *id)
    }

    pub fn agent(&self, key: &AgentKey) -> Option<&Agent> {
        self.machine(&key.machine)?.agents.iter().find(|agent| agent.profile == key.profile)
    }

    /// How the agent is called, or was called last.
    pub fn name(&self, key: &AgentKey) -> SharedString {
        let pinned = || self.pins.iter().find(|pin| pin.key == *key).map(|pin| pin.name.clone());
        let name = self.agent(key).map(|agent| agent.name.clone()).or_else(pinned);
        name.filter(|name| !name.is_empty()).unwrap_or_else(|| key.profile.text())
    }

    /// The agent that this is the permanent chat of.
    pub fn agent_of(&self, chat: &ChatKey) -> Option<AgentKey> {
        let key = AgentKey { machine: chat.machine.clone(), profile: chat.profile.clone() };
        let permanent = self.agent(&key)?.chat()?;
        let is_it = !chat.id.is_empty() && (permanent.id == chat.id || permanent.owner == chat.id);
        is_it.then_some(key)
    }

    /// Whether an agent of this machine has a chat with this id.
    pub fn has_chat(&self, machine: &SharedString, id: &ChatId) -> bool {
        let mut chats = self.machine(machine).into_iter().flat_map(|it| &it.agents).filter_map(Agent::chat);
        chats.any(|chat| chat.id == *id || chat.owner == *id)
    }

    /// Takes over which chats `sessions.changed` names. During a turn it comes every two seconds, and only the end of it
    /// is a reason to ask.
    pub fn sessions_changed(&mut self, machine: &SharedString, payload: &Value, cx: &Context<Self>) {
        let Some(machine) = self.machine_mut(machine) else { return };
        let changes = list(&payload["changes"]).flat_map(|change| list(&change["session_ids"]));
        let ids: Vec<_> = changes.filter_map(Value::as_str).collect();
        let is_named = |agent: &&Agent| {
            agent.chat().is_some_and(|chat| ids.iter().any(|id| *chat.id == **id || *chat.owner == **id))
        };
        let named = machine.agents.iter().filter(is_named).map(|agent| agent.profile.clone());
        let new: Vec<_> = named.filter(|profile| !machine.outdated.contains(profile)).collect();
        machine.outdated.extend(new);
        self.ask_after_turns(cx);
    }

    fn ask_after_turns(&mut self, cx: &Context<Self>) {
        let sidebar = self.sidebar.read(cx);
        for machine in &mut self.machines {
            let count = machine.outdated.len();
            let id = machine.id.clone();
            machine.outdated.retain(|profile| {
                let key = AgentKey { machine: id.clone(), profile: profile.clone() };
                sidebar.sign(&key, cx).is_some_and(|sign| sign.status == Status::Working)
            });
            if machine.outdated.len() < count {
                machine.wake.try_send(Wake::Ask).ok();
            }
        }
    }

    pub fn pins(&self) -> &Pins {
        &self.pins
    }

    /// The pinned agents as they are now.
    pub fn pinned(&self, cx: &gpui::App) -> Vec<Pinned> {
        let pinned = |key: &AgentKey| {
            let sign = self.sidebar.read(cx).sign(key, cx);
            let needs_user =
                |sign: Sign| sign.status == Status::Waiting || sign.stopped.is_some() && sign.has_dot();
            let needs_user = sign.is_some_and(needs_user);
            Pinned {
                key: key.clone(),
                name: self.name(key),
                is_connected: self.machine(&key.machine).is_some_and(|machine| machine.is_connected),
                needs_user,
                has_dot: needs_user || sign.is_some_and(|sign| sign.has_dot()),
            }
        };
        self.pins.iter().map(|pin| pinned(&pin.key)).collect()
    }

    fn change_pins(&mut self, change: impl FnOnce(&mut Pins), cx: &mut Context<Self>) {
        change(&mut self.pins);
        store::save_pinned_agents(self.pins.clone());
        self.look();
        cx.notify();
    }

    pub fn select(&mut self, agent: Option<AgentKey>, cx: &mut Context<Self>) {
        if self.selected != agent {
            self.selected = agent;
            cx.notify();
        }
    }

    /// Whether the list is there.
    pub fn set_listed(&mut self, is_listed: bool) {
        if self.is_listed != is_listed {
            self.is_listed = is_listed;
            self.wake_all(if is_listed { || Wake::Ask } else { || Wake::Look });
        }
    }

    /// Whether the user works with the window.
    pub fn set_active(&mut self, is_active: bool) {
        if self.is_active != is_active {
            self.is_active = is_active;
            self.look();
        }
    }

    /// The menu of this agent opens.
    pub fn open_menu(&mut self, key: &AgentKey, cx: &mut Context<Self>) {
        self.menu = Some(key.clone());
        cx.notify();
    }

    /// The pointer came to an agent, so that no menu is open any more.
    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    pub fn menu(&self) -> Option<&AgentKey> {
        self.menu.as_ref()
    }

    pub fn has_menu(&self, key: &AgentKey) -> bool {
        self.menu.as_ref() == Some(key)
    }

    pub fn selected(&self) -> Option<&AgentKey> {
        self.selected.as_ref()
    }

    fn wake_all(&self, wake: fn() -> Wake) {
        self.machines.iter().for_each(|machine| _ = machine.wake.try_send(wake()));
    }

    fn look(&self) {
        self.wake_all(|| Wake::Look);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.wake_all(|| Wake::Ask);
        cx.notify();
    }

    /// Something happened in the permanent chat of an agent of this machine.
    pub fn outdate(&self, machine: &SharedString) {
        if let Some(machine) = self.machine(machine) {
            machine.wake.try_send(Wake::Ask).ok();
        }
    }

    /// Whether the user sees what Hermes says about the agents of a machine.
    fn is_watched(&self, id: &SharedString) -> bool {
        self.is_active && (self.is_listed || self.pins.iter().any(|pin| pin.key.machine == *id))
    }

    /// Takes over the connection to a machine, or that there is none.
    pub fn set_connection(&mut self, id: &SharedString, session: Option<Session>, cx: &mut Context<Self>) {
        let (wake, wakes) = async_channel::unbounded();
        let is_connected = session.is_some();
        let asking = match session {
            Some(session) => {
                let id = id.clone();
                cx.spawn(async move |this, cx| follow(this, id, session, wakes, cx).await)
            }
            None => Task::ready(()),
        };
        match self.machine_mut(id) {
            Some(machine) => {
                (machine.is_connected, machine.wake, machine.asking) = (is_connected, wake, asking);
                machine.error = None;
            }
            None => self.machines.push(Machine {
                id: id.clone(),
                is_connected,
                agents: Vec::new(),
                has_agents: None,
                error: None,
                photos: HashMap::new(),
                outdated: Vec::new(),
                started_over: HashMap::new(),
                wake,
                asking,
            }),
        }
        cx.notify();
    }

    pub fn remove_machine(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.machines.retain(|machine| machine.id != *id);
        self.change_pins(|pins| pins.remove_machine(id), cx);
        Faces::set(id, Vec::new(), cx);
        self.arrange(cx);
    }

    /// The chat of an agent is in the archive now, so the agent has none until the next message.
    pub fn started_over(&mut self, key: &AgentKey, cx: &mut Context<Self>) {
        let Some(machine) = self.machine_mut(&key.machine) else { return };
        machine.started_over.insert(key.profile.clone(), Instant::now());
        for agent in machine.agents.iter_mut().filter(|agent| agent.profile == key.profile) {
            agent.talk = Talk::None;
        }
        self.show_chats(&key.machine, cx);
        self.outdate(&key.machine);
    }

    /// Takes over what Hermes says about the agents of a machine, which was asked for at `asked_at`. Returns whether to
    /// ask again at all.
    fn answered(
        &mut self,
        id: &SharedString,
        asked_at: Instant,
        answer: Result<Value>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(machine) = self.machine_mut(id) else { return false };
        let agents = match &answer {
            Ok(answer) => roster::parse(answer),
            Err(error) if is_unknown(error) => None,
            Err(error) => {
                let error = Some(SharedString::from(error.to_string()));
                if machine.error != error {
                    machine.error = error;
                    cx.notify();
                }
                return true;
            }
        };
        let (has_agents, mut agents) = (Some(agents.is_some()), agents.unwrap_or_default());
        roster::keep_newer(&mut agents, &machine.agents, &machine.started_over, asked_at);
        let is_same = machine.error.is_none() && machine.has_agents == has_agents && machine.agents == agents;
        if is_same {
            return has_agents == Some(true);
        }
        (machine.error, machine.has_agents) = (None, has_agents);
        machine.agents.clone_from(&agents);
        let mut is_renamed = false;
        for agent in &agents {
            let key = AgentKey { machine: id.clone(), profile: agent.profile.clone() };
            is_renamed |= self.pins.rename(&key, &agent.name);
        }
        if is_renamed {
            store::save_pinned_agents(self.pins.clone());
        }
        self.show_faces(id, cx);
        self.show_chats(id, cx);
        has_agents == Some(true)
    }

    /// Shows which chats the agents of a machine have now.
    fn show_chats(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let agents = self.machine(id).into_iter().flat_map(|machine| &machine.agents);
        let chats = agents
            .filter_map(|agent| Some((agent.profile.clone(), agent.name.clone(), agent.chat()?.clone())));
        let chats = chats.collect();
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_permanent(id, chats, cx));
        self.arrange(cx);
        cx.notify();
    }

    /// The photos that have to be asked for: those that nobody asked for yet, or that changed since.
    fn missing_photos(&self, id: &SharedString) -> Vec<(ProfileId, SharedString)> {
        let Some(machine) = self.machine(id) else { return Vec::new() };
        let is_missing = |agent: &&Agent| {
            let asked = machine.photos.get(&agent.profile);
            agent.has_photo && asked.is_none_or(|(look, _)| *look != agent.look)
        };
        let missing = machine.agents.iter().filter(is_missing);
        missing.map(|agent| (agent.profile.clone(), agent.look.clone())).collect()
    }

    fn take_photo(
        &mut self,
        id: &SharedString,
        profile: ProfileId,
        look: SharedString,
        photo: Option<Arc<RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(machine) = self.machine_mut(id) {
            machine.photos.insert(profile, (look, photo));
            self.show_faces(id, cx);
            cx.notify();
        }
    }

    fn show_faces(&self, id: &SharedString, cx: &mut Context<Self>) {
        let Some(machine) = self.machine(id) else { return };
        let face = |agent: &Agent| {
            let photo = machine.photos.get(&agent.profile).filter(|_| agent.has_photo);
            Face { name: agent.name.clone(), photo: photo.and_then(|(_, photo)| photo.clone()) }
        };
        let faces = machine.agents.iter().map(|agent| (agent.profile.clone(), face(agent))).collect();
        Faces::set(id, faces, cx);
    }

    /// Puts the rows in their order, and draws them again if anything in them is new.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let sidebar = self.sidebar.read(cx);
        let mut rows = Vec::new();
        for machine in &self.machines {
            let name = sidebar.machine_name(&machine.id).filter(|_| sidebar.has_machines());
            for agent in &machine.agents {
                let key = AgentKey { machine: machine.id.clone(), profile: agent.profile.clone() };
                if !sidebar.shows_profile(&key.machine, &key.profile) {
                    continue;
                }
                let sign = sidebar.sign(&key, cx);
                rows.push(Row::new(agent, key, name.clone(), sign));
            }
        }
        sort(&mut rows);
        if self.rows != rows {
            self.rows = rows;
            cx.notify();
        }
    }

    fn header(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let count = Some(self.rows.len()).filter(|count| *count > 0).map(|count| count.to_string());
        let refresh = Button::new("refresh").ghost().small().icon(IconName::RefreshCw).tooltip("Refresh");
        let status = div().flex_1().min_w_0().truncate().pl_1().text_xs().text_color(theme.muted);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .pl_4()
            .pr_2()
            .h(BAR_HEIGHT)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Agents"))
            .child(status.children(count))
            .child(refresh.on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
    }

    /// What isn't as new as it could be, for each machine.
    fn problems(&self, cx: &gpui::App) -> Vec<String> {
        let sidebar = self.sidebar.read(cx);
        let machines = self.machines.iter().filter(|machine| machine.has_agents == Some(true));
        let problem = |machine: &Machine| {
            let text = match (machine.is_connected, &machine.error) {
                (false, _) => "Not connected. New messages come when the connection is back.".to_owned(),
                (true, error) => error.as_ref()?.to_string(),
            };
            let name = sidebar.machine_name(&machine.id).filter(|_| sidebar.has_machines());
            Some(match name {
                Some(name) => format!("{name}: {text}"),
                None => text,
            })
        };
        machines.filter_map(problem).collect()
    }

    fn row(&self, index: usize, row: &Row, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let key = row.key.clone();
        let status = row.sign.map_or(Status::Idle, |sign| sign.status);
        let stopped = row.sign.and_then(|sign| sign.stopped);
        let end = div().flex_none().text_xs().line_height(rems(1.25));
        let end = match (row.state(), status) {
            (Some(state), Status::Working | Status::Running) => end.text_color(theme.accent).child(state),
            (Some(state), Status::Waiting | Status::Idle) => end.text_color(theme.warning).child(state),
            (None, _) => end.text_color(theme.muted).children(row.updated_at.map(|then| ago(then, now()))),
        };
        let dot = row
            .sign
            .filter(Sign::has_dot)
            .map(|_| status_dot(if stopped.is_some() { theme.warning } else { theme.success }));
        let machine = row.machine.clone().map(|name| {
            div().flex_none().max_w(rems(8.)).truncate().text_xs().text_color(theme.faint).child(name)
        });
        let first = div()
            .flex()
            .items_center()
            .gap_2()
            .line_height(rems(1.25))
            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(row.name.clone()))
            .children(machine)
            .child(div().flex_1())
            .children(dot)
            .child(end);
        let menu = self.menu_button(row, theme, cx);
        let second = div()
            .flex()
            .items_center()
            .gap_2()
            .h(rems(1.25))
            .child(
                div().flex_1().min_w_0().truncate().text_xs().text_color(theme.muted).child(row.text.clone()),
            )
            .child(menu);
        let tooltip = [row.name.clone(), row.text.clone()].join("\n").trim().to_owned();
        let content = div()
            // The tooltip belongs to the agent, and must go when another one moves here.
            .id(SharedString::from(format!("{}/{}", key.machine, key.profile)))
            .when(!self.has_menu(&key), |it| it.tooltip(title_tooltip(tooltip.into())))
            .size_full()
            .flex()
            .items_center()
            .gap_3()
            .child(Faces::draw(&key, &row.name, PHOTO, theme, cx))
            .child(div().flex_1().min_w_0().child(first).child(second));
        let is_selected = self.selected.as_ref() == Some(&key);
        let (opened, pressed) = (key.clone(), key);
        div()
            .id(index)
            .group("agent")
            .h(ROW_HEIGHT)
            .w_full()
            .px_2()
            .cursor_pointer()
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(AgentsEvent::Open(opened.clone()))))
            .on_hover(cx.listener(|this, is_hovered: &bool, _, cx| {
                if *is_hovered {
                    this.close_menu(cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| this.open_menu(&pressed, cx)),
            )
            .child(
                div()
                    // Without an id, GPUI doesn't draw again when the pointer enters or leaves.
                    .id("row")
                    .size_full()
                    .px_2()
                    .rounded_md()
                    .map(|row| match is_selected {
                        true => row.bg(theme.accent.opacity(0.14)),
                        false => row.hover(|style| style.bg(theme.hover)),
                    })
                    .child(content),
            )
            .context_menu(self.menu_of(row, cx))
    }

    /// The button with the same menu as a right-click. It shows under the pointer, and stays while its menu is open.
    fn menu_button(&self, row: &Row, theme: Theme, cx: &mut Context<Self>) -> Div {
        let id = SharedString::from(format!("agent-menu-{}/{}", row.key.machine, row.key.profile));
        let icon = gpui_kit::component::Icon::new(IconName::Ellipsis).text_color(theme.muted);
        let button = Button::new(id).ghost().xsmall().icon(icon).tooltip("Pin and more");
        let button = button.dropdown_menu_with_anchor(Anchor::TopRight, self.menu_of(row, cx));
        let is_open = self.has_menu(&row.key);
        let key = row.key.clone();
        div()
            .flex_none()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_menu(&key, cx);
                }),
            )
            .when(!is_open, |it| it.invisible().group_hover("agent", |style| style.visible()))
            .child(button)
    }

    fn menu_of(
        &self,
        row: &Row,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let (agents, sidebar) = (cx.entity(), self.sidebar.downgrade());
        let (key, chat) = (row.key.clone(), row.chat.clone());
        move |menu, _, cx| {
            let menu = add_pin_items(menu, &agents, &key, false, cx);
            let menu = match &chat {
                Some(chat) => add_read_item(menu, &sidebar, chat, cx),
                None => menu,
            };
            let menu = add_today_item_of(menu, &sidebar, &key, cx);
            add_start_over_item(menu, &sidebar, &key, cx)
        }
    }
}

/// Adds what pins an agent to the bar at the left, and what moves it if the menu is of its photo there.
pub fn add_pin_items(
    menu: PopupMenu,
    agents: &Entity<Agents>,
    key: &AgentKey,
    is_photo: bool,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let pins = agents.read(cx).pins();
    let is_pinned = pins.has(key);
    let can_move = [true, false].map(|is_up| pins.can_move(key, is_up));
    let item = |label: &'static str, change: fn(&mut Agents, &AgentKey, &mut Context<Agents>)| {
        let (agents, key) = (agents.clone(), key.clone());
        PopupMenuItem::new(label)
            .on_click(move |_, _, cx| agents.update(cx, |this, cx| change(this, &key, cx)))
    };
    let menu = menu.item(match is_pinned {
        true => item(if is_photo { "Unpin" } else { "Unpin from the left bar" }, |this, key, cx| {
            this.change_pins(|pins| pins.remove(key), cx);
        }),
        false => item("Pin to the left bar", |this, key, cx| {
            let name = this.name(key);
            this.change_pins(|pins| pins.add(key.clone(), name), cx);
        }),
    });
    if !is_photo {
        return menu;
    }
    let up = item("Move up", |this, key, cx| this.change_pins(|pins| pins.shift(key, true), cx));
    let down = item("Move down", |this, key, cx| this.change_pins(|pins| pins.shift(key, false), cx));
    menu.item(up.disabled(!can_move[0])).item(down.disabled(!can_move[1]))
}

impl Render for Agents {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let problems = self.problems(cx).into_iter();
        let problems = problems
            .map(|problem| div().flex_none().px_4().pb_2().text_xs().text_color(theme.error).child(problem));
        let nothing = self.rows.is_empty().then(|| {
            div().flex_none().px_4().py_2().text_color(theme.muted).child("No agents with the profiles shown")
        });
        let rows = uniform_list(
            "agents",
            self.rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let rows = range.filter_map(|index| Some((index, this.rows.get(index)?)));
                rows.map(|(index, row)| this.row(index, row, theme, cx)).collect::<Vec<_>>()
            }),
        );
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.panel)
            .child(self.header(theme, cx))
            .children(problems)
            .children(nothing)
            .child(rows.track_scroll(&self.scroll).flex_1().min_h_0().pb_2())
    }
}

/// Asks one question at a time over a connection for it, which is made again if it was lost since the last one.
async fn ask(line: &mut Option<Line>, session: &Session, method: &str, params: Value) -> Result<Value> {
    let mut can_retry = line.is_some();
    loop {
        if line.is_none() {
            *line = Some(Line::open(session).await?);
        }
        let Some(open) = line.as_mut() else { continue };
        let answer = open.work(method, params.clone()).await;
        let is_lost = answer.as_ref().is_err_and(|error| error.downcast_ref::<Refusal>().is_none());
        if is_lost {
            *line = None;
        }
        if !is_lost || !std::mem::take(&mut can_retry) {
            return answer;
        }
    }
}

/// The photo in the answer of `profiles.get_asset`, if there is one that can be shown.
fn photo_of(asset: &Value) -> Option<Arc<RenderImage>> {
    let (head, data) = string(asset, "data").split_once(',')?;
    let is_image = asset["found"] != false && head.starts_with("data:image/") && head.ends_with(";base64");
    let bytes = BASE64_STANDARD.decode(data).ok().filter(|_| is_image)?;
    Picture::face(&bytes).ok()
}

/// Waits until there is a reason to ask, and says which. `pause` is missing if time alone is none.
async fn rest(line: &mut Option<Line>, wakes: &Receiver<Wake>, pause: Option<Duration>) -> Option<Wake> {
    let until = async {
        let (wake, timer) = (wakes.recv().fuse(), async {
            match pause {
                Some(pause) => _ = Timer::after(pause).await,
                None => futures::future::pending().await,
            }
        });
        let timer = timer.fuse();
        pin_mut!(wake, timer);
        select_biased! {
            wake = wake => wake.ok(),
            () = timer => Some(Wake::Ask),
        }
    };
    match line {
        Some(line) => line.wait(until).await,
        None => until.await,
    }
}

/// How long until Hermes is asked again without another reason. `since` is how long ago it answered.
fn pause(is_watched: bool, is_known: bool, tries: usize, since: Duration) -> Option<Duration> {
    let pause = match is_known {
        true => is_watched.then_some(PAUSE),
        // It isn't known yet whether there are agents at all.
        false => RETRIES.get(tries).map(|seconds| Duration::from_secs(*seconds)),
    };
    pause.map(|pause| pause.saturating_sub(since))
}

/// Asks a machine for its agents as long as it is connected and knows any, always one question at a time.
async fn follow(
    this: WeakEntity<Agents>,
    id: SharedString,
    session: Session,
    wakes: Receiver<Wake>,
    cx: &mut AsyncApp,
) {
    let mut line: Option<Line> = None;
    let mut tries: usize = 0;
    loop {
        let asked_at = Instant::now();
        let (kept, answer) = {
            let session = session.clone();
            cx.background_spawn(async move {
                let answer =
                    ask(&mut line, &session, "profiles.list", json!({"include_sessions": true})).await;
                (line, answer)
            })
            .await
        };
        line = kept;
        let answered_at = Instant::now();
        tries = if answer.is_ok() { 0 } else { tries + 1 };
        if !matches!(this.update(cx, |this, cx| this.answered(&id, asked_at, answer, cx)), Ok(true)) {
            return;
        }
        let Ok(missing) = this.read_with(cx, |this, _| this.missing_photos(&id)) else { return };
        for (profile, look) in missing {
            let session = session.clone();
            let params = json!({"name": profile, "asset": "avatar"});
            let (kept, answer) = cx
                .background_spawn(async move {
                    let answer = ask(&mut line, &session, "profiles.get_asset", params).await;
                    // Hermes refuses one that it doesn't have, or can't read. A lost connection says nothing.
                    let photo = match answer {
                        Ok(asset) => Some(photo_of(&asset)),
                        Err(error) => error.downcast_ref::<Refusal>().map(|_| None),
                    };
                    (line, photo)
                })
                .await;
            line = kept;
            let Some(photo) = answer else { break };
            if this.update(cx, |this, cx| this.take_photo(&id, profile, look, photo, cx)).is_err() {
                return;
            }
        }
        loop {
            let state = this.read_with(cx, |this, _| {
                let is_known = this.machine(&id).is_some_and(|machine| machine.has_agents.is_some());
                (this.is_watched(&id), is_known)
            });
            let Ok((is_watched, is_known)) = state else { return };
            if !is_watched {
                line = None;
            }
            let pause = pause(is_watched, is_known, tries.saturating_sub(1), answered_at.elapsed());
            let wakes_there = wakes.clone();
            let (kept, wake) = cx
                .background_spawn(async move {
                    let wake = rest(&mut line, &wakes_there, pause).await;
                    (line, wake)
                })
                .await;
            line = kept;
            match wake {
                Some(Wake::Ask) => break,
                Some(Wake::Look) => {}
                None => return,
            }
        }
        cx.background_executor().timer(UPDATE_DELAY).await;
        // Many reasons ask once.
        while wakes.try_recv().is_ok() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_from_time_to_time_only_while_somebody_looks() {
        let seconds = Duration::from_secs;
        assert_eq!(pause(true, true, 0, seconds(0)), Some(PAUSE));
        assert_eq!(pause(true, true, 0, seconds(5)), Some(seconds(10)));
        assert_eq!(pause(true, true, 0, seconds(90)), Some(seconds(0)), "the user came back");
        assert_eq!(pause(false, true, 0, seconds(90)), None);
        // Nobody knows yet whether there are agents.
        let retries = [0, 1, 2, 3].map(|tries| pause(false, false, tries, seconds(0)));
        assert_eq!(retries, [Some(seconds(2)), Some(seconds(10)), Some(seconds(60)), None]);
    }

    fn row(profile: &str, chat: Value, sign: Option<Sign>) -> Row {
        let answer = json!({"profiles": [{"name": profile, "canonical_session": chat}]});
        let agent = roster::parse(&answer).unwrap().remove(0);
        Row::new(&agent, AgentKey { machine: "m".into(), profile: profile.into() }, None, sign)
    }

    fn sign(status: Status) -> Sign {
        Sign { status, is_missed: false, stopped: None, updated_at: None }
    }

    #[test]
    fn a_row_says_who_it_is_and_what_goes_on() {
        let chat = json!({"id": "a", "resolved_id": "b", "preview": "The beds\nare dry", "last_active": 5.});
        let idle = row("garden", chat.clone(), None);
        assert_eq!((&*idle.name, &*idle.text, idle.updated_at), ("garden", "The beds are dry", Some(5.)));
        // It opens the last part of a compressed chat, and never says what Hermes calls it.
        let opened = idle.chat.clone().unwrap();
        assert_eq!((opened.key.id, &*opened.title), ("b".into(), "garden"));
        assert_eq!(idle.state(), None);
        let state = |sign| row("garden", chat.clone(), Some(sign)).state();
        assert_eq!(state(sign(Status::Working)), Some("Working"));
        assert_eq!(state(sign(Status::Waiting)), Some("Needs you"));
        assert_eq!(state(sign(Status::Idle)), None);
        let stopped = Some("Limit");
        assert_eq!(state(Sign { stopped, ..sign(Status::Idle) }), stopped);
        assert_eq!(state(Sign { stopped, ..sign(Status::Working) }), Some("Working"), "it goes on already");
        let empty = row("garden", Value::Null, None);
        assert_eq!((&*empty.text, empty.updated_at, empty.chat), ("No messages yet", None, None));
    }

    #[test]
    fn the_last_message_of_all_machines_comes_first() {
        let chat = |time: f64| json!({"id": "a", "last_active": time});
        let news = Sign { updated_at: Some(9.), ..sign(Status::Idle) };
        let mut rows = [
            row("shed", Value::Null, None),
            row("garden", chat(3.), None),
            row("kitchen", chat(2.), Some(news)),
            row("attic", Value::Null, None),
        ];
        sort(&mut rows);
        assert_eq!(rows.map(|row| row.name), ["kitchen", "garden", "attic", "shed"]);
    }

    #[test]
    fn a_photo_that_cannot_be_shown_is_none() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let data = BASE64_STANDARD.encode(bytes.get_ref());
        let asset = |data: String| photo_of(&json!({"found": true, "mime": "image/png", "data": data}));
        assert!(asset(format!("data:image/png;base64,{data}")).is_some());
        assert!(asset(format!("data:text/html;base64,{data}")).is_none());
        assert!(asset("data:image/png;base64,!".into()).is_none());
        assert!(asset(data).is_none());
        assert!(photo_of(&json!({"found": false})).is_none());
    }
}
