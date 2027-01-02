//! The window's content: the rail, the list of chats or of something else, what is open or the settings, and a live
//! connection to each machine.

mod agents;
mod announce;
mod board;
mod closing;
mod pages;
mod rail;
mod renew;
mod rooms;
mod routines;
mod sign_ins;
mod start_over;
mod tasks;
mod terminals;
mod today;
mod usage;

use self::{
    agents::{draft_of, is_same},
    announce::Announcer,
    closing::Question,
    rail::{Section, Unread},
    renew::{Line, Renewal},
};
use crate::{
    agents::{AgentKey, Agents, Faces, Pinned},
    api::{Refusal, Session},
    board::Kanban,
    chat::{
        ChatEvent, ChatKey, ChatRef, ChatView, MOVED, Page, Parts, Status, Unsent, Wish, resend::Resends,
    },
    config::{self, Machine},
    device::{self, Route},
    drafts::Drafts,
    files::{self, Copies},
    find::Searched,
    gateway::{self, Gateway, Offer},
    groups::Groups,
    ids::{ChatId, ProfileId, RequestId},
    inbox::{Inbox, InboxEvent},
    layout::Layout,
    limits::{Limits, Why},
    preferences::Preferences,
    routine::RoutineView,
    routines::Routines,
    settings::{
        self, MachineState, SettingsEvent, SettingsView,
        defaults::{self, Defaults, DefaultsEvent},
    },
    sidebar::{Sidebar, SidebarEvent, Statuses},
    sign_ins::{SignIns, notices as sign_in_notices},
    store, terminal,
    theme::{self, Theme},
    tiles::{AgentTab, PageKind, PageTab, Tab, TabRef, Tiles, TilesEvent, TodayTab},
    transcript::{Event, REQUEST},
    usage::Usage,
    voice::Dictates,
    warnings::Warnings,
    work::{self, Counts, Overviews},
};
use anyhow::Result;
use async_channel::{Receiver, Sender};
use futures::{FutureExt, future::join_all, select_biased};
use gpui::{
    AnyWindowHandle, App, AsyncApp, Context, Div, Entity, KeyBinding, MouseButton, NoAction, SharedString,
    StyleRefinement, SystemNotification, Task, WeakEntity, Window, div, prelude::*,
};
use gpui_kit::component::WindowExt;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

gpui::actions!(hermes, [NextTab, PreviousTab, CloseTab, NewChat, Find, AskAside, Dictate]);

#[derive(Clone, Copy)]
enum Shortcut {
    Go { is_before: bool },
    CloseTab,
    NewChat,
    Find,
    AskAside,
    Dictate,
}

/// All keys of the app: for the next tab, the one before, and to close, begin, find, ask on the side and dictate.
fn keys(is_mac: bool) -> [&'static str; 7] {
    let [next, previous] = ["ctrl-tab", "ctrl-shift-tab"];
    match is_mac {
        true => [next, previous, "cmd-w", "cmd-n", "cmd-f", "cmd-b", "cmd-shift-d"],
        false => [next, previous, "ctrl-w", "ctrl-n", "ctrl-f", "ctrl-b", "ctrl-shift-d"],
    }
}

/// More keys for two of them, which a terminal leaves to the app.
const WITH_SHIFT: [&str; 2] = ["ctrl-shift-w", "ctrl-shift-n"];

/// The keys of a terminal: to copy and paste, to paste as in older programs, and to scroll by a page or to an end.
fn terminal_keys(is_mac: bool) -> [&'static str; 7] {
    let [copy, paste] = if is_mac { ["cmd-c", "cmd-v"] } else { ["ctrl-shift-c", "ctrl-shift-v"] };
    [copy, paste, "shift-insert", "shift-pageup", "shift-pagedown", "shift-home", "shift-end"]
}

/// What the app or GPUI Kit does with a key elsewhere, and what the shell gets in a terminal.
const KEYS_OF_A_SHELL: [&str; 8] =
    ["ctrl-w", "ctrl-n", "ctrl-f", "ctrl-b", "ctrl-c", "tab", "shift-tab", "shift-f10"];

pub fn bind_keys(cx: &mut App) {
    let [next, previous, close, new, find, aside, dictate] = keys(cfg!(target_os = "macos"));
    cx.bind_keys([
        KeyBinding::new(next, NextTab, None),
        KeyBinding::new(previous, PreviousTab, None),
        KeyBinding::new(close, CloseTab, None),
        KeyBinding::new(new, NewChat, None),
        KeyBinding::new(find, Find, None),
        // Text fields would search in themselves.
        KeyBinding::new(find, Find, Some("Input")),
        KeyBinding::new(aside, AskAside, None),
        KeyBinding::new(dictate, Dictate, None),
    ]);
    if !cfg!(target_os = "macos") {
        let [close, new] = WITH_SHIFT;
        cx.bind_keys([KeyBinding::new(close, CloseTab, None), KeyBinding::new(new, NewChat, None)]);
    }
    let here = Some(terminal::CONTEXT);
    let [copy, paste, insert, up, down, top, bottom] = terminal_keys(cfg!(target_os = "macos"));
    cx.bind_keys(KEYS_OF_A_SHELL.map(|key| KeyBinding::new(key, NoAction, here)));
    cx.bind_keys([
        KeyBinding::new(copy, terminal::Copy, here),
        KeyBinding::new(paste, terminal::Paste, here),
        KeyBinding::new(insert, terminal::Paste, here),
        KeyBinding::new(up, terminal::PageUp, here),
        KeyBinding::new(down, terminal::PageDown, here),
        KeyBinding::new(top, terminal::Top, here),
        KeyBinding::new(bottom, terminal::Bottom, here),
    ]);
}

/// The pauses before each new try to connect. The last one repeats.
const PAUSES: [u64; 5] = [1, 2, 5, 10, 30];

/// Many changes to the arrangement at nearly the same time are saved once.
const SAVE_DELAY: Duration = Duration::from_millis(300);

/// How often Hermes is asked what it does while it works, and otherwise. Changes of the list ask at once.
const BUSY_PAUSE: Duration = Duration::from_secs(4);
const IDLE_PAUSE: Duration = Duration::from_secs(20);

/// The same for what goes on besides the turns. The list can change every two seconds during a turn, so there is
/// a pause that nothing makes shorter.
const LEAST_WORK_PAUSE: Duration = Duration::from_secs(5);
const BUSY_WORK_PAUSE: Duration = Duration::from_secs(10);

/// Many changes of the list at nearly the same time ask once.
const ASK_DELAY: Duration = Duration::from_millis(300);

/// How long a question for this computer waits until the user is told once more. Hermes gives up after seven minutes.
const REMINDER: Duration = Duration::from_secs(120);

const ASKS_FOR_COMPUTER: &str = "Hermes asks to use this computer.";

/// How many chats that aren't shown any more are kept, so that the user can come back to them at once.
const MAX_KEPT: usize = 12;

/// How many of the most recent chats of a machine are read ahead when it is connected.
const READ_AHEAD: usize = 20;

/// How many chats that were read ahead are kept.
const MAX_AHEAD: usize = 40;

pub struct Workspace {
    window: AnyWindowHandle,
    hosts: Vec<Host>,
    sidebar: Entity<Sidebar>,
    agents: Entity<Agents>,
    /// What the rail shows of the pinned agents.
    pinned: Vec<Pinned>,
    /// The agent whose chat is shown, and the one whose menu is open.
    pin_state: (Option<AgentKey>, Option<AgentKey>),
    inbox: Entity<Inbox>,
    groups: Entity<Groups>,
    routines: Entity<Routines>,
    usage: Entity<Usage>,
    kanban: Entity<Kanban>,
    /// Which of these is shown.
    section: Section,
    unread: Unread,
    tiles: Entity<Tiles>,
    /// The tabs whose newest messages were drawn last, in a window in use and with nothing in front of them.
    drawn: Vec<Tab>,
    /// They are shown instead of the list and the tiles.
    settings: Option<Entity<SettingsView>>,
    /// The page of the settings that was open last.
    settings_page: settings::Page,
    /// The default models in the settings, where a change goes on if they are closed.
    defaults: Entity<Defaults>,
    /// Why the machines can't be saved or read.
    problem: Option<SharedString>,
    /// The file of machines can't be read, so it must not be replaced.
    is_file_broken: bool,
    /// Chats that the user left, the latest last. They still follow what happens.
    kept: Vec<Entity<ChatView>>,
    /// Chats that the user may open next, the latest last.
    ahead: Vec<Ahead>,
    /// Text that wasn't sent, for the chats that aren't open.
    drafts: HashMap<ChatKey, Unsent>,
    /// Routines that aren't open, with changes that weren't saved.
    unsaved: Vec<Entity<RoutineView>>,
    /// The notifications that may still be there.
    notified: HashSet<SharedString>,
    /// What the desktop is told about results of routines.
    announcer: Announcer,
    /// Asks whether to close the window.
    closing: Question,
    saving: Task<()>,
}

struct Ahead {
    key: ChatKey,
    /// The chat's last change when it was read.
    updated_at: Option<f64>,
    /// The chat with its newest messages, ready to be shown but not connected. It is missing while they
    /// are being read.
    chat: Option<Entity<ChatView>>,
}

/// A machine and its connection.
struct Host {
    machine: Machine,
    connection: Option<(Arc<Gateway>, Session)>,
    /// Why there is no connection.
    problem: Option<SharedString>,
    /// The problem stays until the user changes or unlocks something.
    needs_user: bool,
    /// Its most recent chats were read ahead.
    is_read_ahead: bool,
    /// What Hermes wants from this computer for chats that are still being read.
    requests: Vec<Event>,
    /// Ends a pause before the next try to connect.
    wake: Sender<()>,
    _connection: Task<()>,
    /// Asks at once what Hermes does.
    ask: Sender<()>,
    /// Asks from time to time what Hermes does, as long as there is a connection.
    asking: Task<()>,
    /// The same for what goes on besides the turns.
    ask_work: Sender<()>,
    asking_work: Task<()>,
    overviews: Overviews,
    renewal: Renewal,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        theme::follow_system(window, cx);
        theme::install_mode(cx);

        let sidebar = cx.new(|cx| Sidebar::new(window, cx));
        cx.subscribe_in(&sidebar, window, Self::sidebar_event).detach();
        let agents = cx.new(|cx| Agents::new(sidebar.clone(), cx));
        cx.subscribe_in(&agents, window, Self::agents_event).detach();
        cx.observe(&agents, |this, _, cx| this.agents_changed(cx)).detach();
        cx.observe_global::<Faces>(|this, cx| {
            // The tabs show them too.
            this.tiles.update(cx, |_, cx| cx.notify());
            cx.notify();
        })
        .detach();
        let inbox = cx.new(|cx| Inbox::new(sidebar.clone(), cx));
        cx.subscribe_in(&inbox, window, Self::inbox_event).detach();
        let groups = cx.new(|cx| Groups::new(sidebar.clone(), cx));
        cx.subscribe_in(&groups, window, Self::groups_event).detach();
        let routines = cx.new(|cx| Routines::new(sidebar.clone(), inbox.clone(), cx));
        cx.subscribe_in(&routines, window, Self::routines_event).detach();
        let usage = cx.new(Usage::new);
        cx.subscribe_in(&usage, window, Self::usage_event).detach();
        let kanban = cx.new(|cx| Kanban::new(window, cx));
        cx.subscribe_in(&kanban, window, Self::kanban_event).detach();
        cx.observe(&sidebar, |this, sidebar, cx| {
            let shown = sidebar.read(cx).choices();
            this.groups.update(cx, |groups, cx| groups.set_profiles(shown.clone(), cx));
            this.routines.update(cx, |routines, cx| routines.set_profiles(shown.clone(), cx));
            this.inbox.update(cx, |inbox, cx| inbox.set_profiles(shown, cx));
            this.update_usage(cx);
            this.update_kanban(cx);
            this.update_sign_ins(cx);
            this.count(cx);
            this.update_defaults(cx);
            if this.section != Section::Chats {
                // Below the other pages is what the list says.
                cx.notify();
            }
        })
        .detach();
        cx.observe(&inbox, |this, _, cx| this.count(cx)).detach();
        cx.observe(&groups, |this, _, cx| this.count(cx)).detach();
        cx.observe(&routines, |this, _, cx| this.count(cx)).detach();
        cx.observe(&usage, |this, _, cx| this.count(cx)).detach();
        cx.observe(&kanban, |this, kanban, cx| {
            let machines = kanban.read(cx).with_boards();
            this.sidebar.update(cx, |sidebar, _| sidebar.set_boards(machines));
            this.count(cx);
        })
        .detach();

        let sign_ins = SignIns::of(cx);
        cx.observe(&sign_ins, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&sign_ins, window, Self::open_to_renew).detach();

        // This comes each minute while there are limits.
        let limits = Limits::of(cx);
        cx.observe_in(&limits, window, |this, _, window, cx| this.ask_limits(window, cx)).detach();
        cx.observe_window_activation(window, |this, window, cx| {
            this.look(window, cx);
            this.ask_limits(window, cx);
            if window.is_window_active() {
                files::look(cx);
                // The user is here, so nothing has to be announced any more.
                for tag in this.notified.drain() {
                    cx.dismiss_system_notification(&tag).detach();
                }
            }
        })
        .detach();
        let (this, handle) = (cx.weak_entity(), window.window_handle());
        cx.on_system_notification_response(move |response, cx| {
            let this = this.clone();
            let show = |_, window: &mut Window, cx: &mut gpui::App| {
                window.activate_window();
                this.update(cx, |this, cx| this.show_notified(&response.tag, window, cx)).ok();
            };
            handle.update(cx, show).ok();
        });

        Self::listen(window, cx);
        Self::listen_to_close(window, cx);
        let defaults = cx.new(|_| Defaults::new(window));
        cx.subscribe(&defaults, Self::defaults_event).detach();
        let mut this = Self {
            window: window.window_handle(),
            hosts: Vec::new(),
            tiles: cx.new(|_| Tiles::new(Layout::default(), sidebar.downgrade())),
            sidebar,
            agents,
            pinned: Vec::new(),
            pin_state: (None, None),
            inbox,
            groups,
            routines,
            usage,
            kanban,
            section: Section::Chats,
            unread: Unread::default(),
            drawn: Vec::new(),
            settings: None,
            settings_page: settings::Page::default(),
            defaults,
            problem: None,
            is_file_broken: false,
            kept: Vec::new(),
            ahead: Vec::new(),
            drafts: HashMap::new(),
            unsaved: Vec::new(),
            notified: HashSet::new(),
            announcer: Announcer::default(),
            closing: Question::default(),
            saving: Task::ready(()),
        };
        match store::machines() {
            Ok(Some(machines)) => machines.into_iter().for_each(|machine| this.connect(machine, None, cx)),
            Ok(None) => this.import(cx),
            Err(error) => {
                this.problem = Some(format!("{error:#}").into());
                this.is_file_broken = true;
            }
        }
        this.restore_chats(window, cx);
        this.update_pins(cx);
        cx.subscribe_in(&this.tiles, window, Self::tiles_event).detach();
        if this.hosts.is_empty() {
            this.open_settings(window, cx);
        }
        this
    }

    /// Listens to the shortcuts, wherever the cursor is.
    fn listen(window: &mut Window, cx: &mut Context<Self>) {
        let (this, handle) = (cx.weak_entity(), window.window_handle());
        let run = move |shortcut, cx: &mut App| {
            let this = this.clone();
            // The window is still busy with the key.
            cx.defer(move |cx| {
                let run = |_, window: &mut Window, cx: &mut App| {
                    this.update(cx, |this, cx| this.shortcut(shortcut, window, cx)).ok();
                };
                handle.update(cx, run).ok();
            });
        };
        let (next, previous, close, find) = (run.clone(), run.clone(), run.clone(), run.clone());
        let (aside, dictate) = (run.clone(), run.clone());
        let app: &mut App = cx;
        app.on_action(move |_: &NextTab, cx| next(Shortcut::Go { is_before: false }, cx));
        app.on_action(move |_: &PreviousTab, cx| previous(Shortcut::Go { is_before: true }, cx));
        app.on_action(move |_: &CloseTab, cx| close(Shortcut::CloseTab, cx));
        app.on_action(move |_: &Find, cx| find(Shortcut::Find, cx));
        app.on_action(move |_: &AskAside, cx| aside(Shortcut::AskAside, cx));
        app.on_action(move |_: &Dictate, cx| dictate(Shortcut::Dictate, cx));
        app.on_action(move |_: &NewChat, cx| run(Shortcut::NewChat, cx));
    }

    fn shortcut(&mut self, shortcut: Shortcut, window: &mut Window, cx: &mut Context<Self>) {
        // A dialog waits for an answer, and the first machine has to be added before anything else.
        if window.has_active_dialog(cx) || self.hosts.is_empty() {
            return;
        }
        let mut active = self.tiles.read(cx).active().cloned();
        let (was_covered, was_in_settings) = (self.is_covered(cx), self.settings.is_some());
        self.close_settings(cx);
        // What they are for is in the chat that the user has beside the kanban board or the usage.
        let is_for_chat =
            matches!(shortcut, Shortcut::NewChat | Shortcut::Find | Shortcut::AskAside | Shortcut::Dictate);
        if is_for_chat && matches!(active, Some(Tab::Kanban(_) | Tab::Usage(_) | Tab::Today(_))) {
            active = self.tiles.read(cx).beside_page().cloned();
            // A terminal would get what the user types next.
            let has_chat = matches!(active, Some(Tab::Chat(_) | Tab::Room(_)));
            if let Some(tab) = active.as_ref().filter(|_| has_chat && !matches!(shortcut, Shortcut::NewChat))
            {
                self.tiles.update(cx, |tiles, cx| tiles.show(tab, window, cx));
            }
        }
        let is_back = was_in_settings || was_covered && is_for_chat;
        match (shortcut, active) {
            (Shortcut::NewChat, active) => {
                let current = active.and_then(|tab| {
                    let (machine, profile, _) = tab.key(cx)?;
                    Some((machine.clone(), profile.clone()))
                });
                // A group can be open without its machine.
                let current = current.filter(|(machine, _)| self.host(machine).is_some());
                let Some((machine, profile)) = current.or_else(|| self.sidebar.read(cx).usual_profile())
                else {
                    return;
                };
                self.open_new(machine, profile, window, cx);
            }
            (Shortcut::Find, Some(Tab::Chat(chat))) => {
                chat.update(cx, |chat, cx| chat.open_finder(window, cx));
            }
            (Shortcut::Find, Some(Tab::Room(room))) => {
                room.update(cx, |room, cx| room.open_finder(window, cx));
            }
            // The settings were in front of the chat, or the kanban board or the usage.
            (_, Some(tab)) if is_back => {
                self.tiles.update(cx, |tiles, cx| tiles.show(&tab, window, cx));
            }
            (Shortcut::AskAside, Some(Tab::Chat(chat))) => {
                chat.update(cx, |chat, cx| chat.toggle_side(window, cx));
            }
            // The microphone is only for a tab that the user sees, so this comes after it was covered.
            (Shortcut::Dictate, Some(Tab::Chat(chat))) => {
                chat.update(cx, |chat, cx| chat.dictate_by_key(window, cx));
            }
            (Shortcut::Dictate, Some(Tab::Room(room))) => {
                room.update(cx, |room, cx| room.dictate_by_key(window, cx));
            }
            (Shortcut::CloseTab, Some(tab)) => {
                self.tiles.update(cx, |tiles, cx| tiles.close(&tab, window, cx));
            }
            (Shortcut::Go { is_before }, Some(_)) => {
                self.tiles.update(cx, |tiles, cx| tiles.go(is_before, window, cx));
            }
            (Shortcut::Find | Shortcut::AskAside | Shortcut::Dictate, Some(_)) | (_, None) => {}
        }
    }

    /// Takes over the machine of the `.env` file, which earlier versions used.
    fn import(&mut self, cx: &mut Context<Self>) {
        let Some(config) = config::from_env_file() else { return };
        let machine = Machine {
            id: config::new_id(),
            name: config::host(&config.url).into(),
            url: config.url.clone(),
            username: config.username.clone(),
        };
        let saving = machine.save_password(&config.password, cx);
        self.connect(machine, Some(Session::new(config, None)), cx);
        cx.spawn(async move |this, cx| {
            let result = saving.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.save_machines(cx),
                    // The next launch tries again.
                    Err(error) => this.problem = Some(format!("{error:#}").into()),
                }
                this.update_settings(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Opens the chats of the last time.
    fn restore_chats(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = store::layout() else { return };
        let layout = layout.filter_map(|tab: TabRef| {
            if let Some((machine, ..)) = tab.key() {
                self.host(machine)?;
            }
            Some(match tab {
                TabRef::Chat(chat) => Tab::Chat(self.new_chat(chat, None, window, cx)),
                TabRef::Agent(AgentTab { chat, .. }) => {
                    let (machine, profile) = (chat.key.machine.clone(), chat.key.profile.clone());
                    Tab::Chat(self.new_chat(chat, Some(AgentKey { machine, profile }), window, cx))
                }
                TabRef::Room(room) => Tab::Room(self.new_room(room, window, cx)),
                TabRef::Routine(routine) => Tab::Routine(self.routine(&routine, window, cx)),
                TabRef::Page(PageTab { page }) => self.page_tab(page)?,
                TabRef::Today(TodayTab { today }) => {
                    self.host(&today.machine)?;
                    Tab::Today(self.new_today(today, window, cx))
                }
            })
        });
        self.tiles = cx.new(|_| Tiles::new(layout, self.sidebar.downgrade()));
        self.mark_active(cx);
    }

    /// Starts to connect to a machine, or connects again after a change. Without a session, the password
    /// comes from the keyring.
    fn connect(&mut self, machine: Machine, session: Option<Session>, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_machine(&machine, cx));
        if self.host(&machine.id).is_some_and(|host| !host.machine.is_same_login(&machine)) {
            for chat in self.chats_of(&machine.id, cx) {
                chat.update(cx, |chat, cx| chat.lose_access(MOVED, cx));
            }
            SignIns::of(cx).update(cx, |sign_ins, cx| sign_ins.forget(&machine.id, cx));
            for terminal in self.terminals_of(&machine.id, cx) {
                terminal.update(cx, |terminal, cx| terminal.moved(cx));
            }
        }
        self.disconnected(&machine.id, None, cx);
        let renewal = self.host(&machine.id).map(|host| host.renewal.of_next_host()).unwrap_or_default();
        let (wake, woken) = async_channel::bounded(1);
        let connection = Connection { machine: machine.clone(), woken };
        let task = cx.spawn(async move |this, cx| connection.keep(this, session, cx).await);
        let host = Host {
            machine,
            connection: None,
            problem: None,
            needs_user: false,
            is_read_ahead: false,
            requests: Vec::new(),
            wake,
            _connection: task,
            ask: async_channel::bounded(1).0,
            asking: Task::ready(()),
            ask_work: async_channel::bounded(1).0,
            asking_work: Task::ready(()),
            overviews: Overviews::default(),
            renewal,
        };
        match self.hosts.iter_mut().find(|it| it.machine.id == host.machine.id) {
            Some(old) => *old = host,
            None => self.hosts.push(host),
        }
        self.name_terminals(cx);
    }

    fn sidebar_event(
        &mut self,
        _: &Entity<Sidebar>,
        event: &SidebarEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SidebarEvent::Listed => {
                // A chat gets its title after its first turn.
                for chat in self.tiles.read(cx).chats() {
                    if chat.read(cx).is_permanent() {
                        continue;
                    }
                    if let Some(title) = self.sidebar.read(cx).title(&chat.read(cx).key) {
                        chat.update(cx, |chat, cx| chat.set_title(title, cx));
                    }
                }
                self.update_todays(cx);
                self.read_recent_ahead(cx);
            }
            SidebarEvent::Open(chat) => self.open(chat, window, cx),
            SidebarEvent::New(machine, profile, home) => {
                let chat = self.open_new(machine.clone(), profile.clone(), window, cx);
                if let Some(chat) = chat {
                    chat.update(cx, |chat, cx| chat.set_home(home.clone(), cx));
                }
            }
            SidebarEvent::Terminal => self.choose_terminal(window, cx),
            SidebarEvent::Hovered(key) => {
                if let Some(reading) = self.read_ahead(key.clone(), cx) {
                    reading.detach();
                }
            }
            SidebarEvent::Removed(key) => {
                // An archived chat is still there, so Hermes is asked.
                for today in self.todays_of(key, cx) {
                    today.update(cx, |today, cx| today.look_for_chat(cx));
                }
                if let Some(chat) = self.find(key, cx) {
                    chat.update(cx, |chat, cx| chat.leave(cx));
                    self.tiles.update(cx, |tiles, cx| tiles.remove(&chat.into(), window, cx));
                }
                if let Some(index) = self.kept.iter().position(|chat| chat.read(cx).key == *key) {
                    self.kept.remove(index).update(cx, |chat, cx| chat.leave(cx));
                }
                self.ahead.retain(|ahead| ahead.key != *key);
                self.drafts.remove(key);
                Resends::retain(cx, |copy| copy.chat != *key || !copy.is_unsaved());
                Copies::chat_left(key, cx);
                self.chats_changed(&key.machine, cx);
            }
            SidebarEvent::Restored(key) => self.inbox.update(cx, |inbox, cx| inbox.restored(key, cx)),
            SidebarEvent::Marked { key, is_unread } => {
                self.inbox.update(cx, |inbox, cx| inbox.marked(key, *is_unread, cx));
            }
            SidebarEvent::Remove { chat, is_deleted } => self.remove_chat(chat, *is_deleted, window, cx),
            SidebarEvent::StartOver(agent) => self.ask_to_start_over(agent, window, cx),
            SidebarEvent::Today(chat) => self.open_today(chat, window, cx),
            SidebarEvent::Refresh => self.wake_all(),
        }
    }

    fn inbox_event(
        &mut self,
        _: &Entity<Inbox>,
        event: &InboxEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InboxEvent::Open(chat) => self.open(chat, window, cx),
            InboxEvent::Refresh => self.wake_all(),
            InboxEvent::Arrived(items) => self.announce(items.clone(), window, cx),
            InboxEvent::Ask(question) => self.ask_to_clean(question, window, cx),
            InboxEvent::Deleted(keys) => self.sidebar.update(cx, |sidebar, cx| sidebar.deleted(keys, cx)),
            InboxEvent::Archive(what) => self.archive_results(what, cx),
            InboxEvent::Moved { keys, is_archived } => self.results_moved(keys, *is_archived, cx),
        }
    }

    /// Shows a chat, in a new tab if it isn't open.
    fn open(&mut self, chat: &ChatRef, window: &mut Window, cx: &mut Context<Self>) {
        self.show_chat(chat, None, window, cx);
    }

    /// The same for the one chat of `agent`, if there is one.
    fn show_chat(
        &mut self,
        chat: &ChatRef,
        agent: Option<AgentKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.wake_all();
        self.close_settings(cx);
        if let Some(open) = self.find_chat(&chat.key, agent.as_ref(), cx) {
            return self.tiles.update(cx, |tiles, cx| tiles.show(&open.into(), window, cx));
        }
        let chat = self.new_chat(chat.clone(), agent, window, cx);
        self.tiles.update(cx, |tiles, cx| tiles.open(chat.into(), window, cx));
    }

    /// Shows an empty chat, which may be there already.
    fn open_new(
        &mut self,
        machine: SharedString,
        profile: ProfileId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ChatView>> {
        let key = ChatKey { machine, profile, id: ChatId::default() };
        self.open(&ChatRef { key: key.clone(), title: "New chat".into() }, window, cx);
        self.find(&key, cx)
    }

    /// Does what a command in a chat wants from the rest of the app.
    fn grant(&mut self, wish: &Wish, chat: &Entity<ChatView>, window: &mut Window, cx: &mut Context<Self>) {
        let chat = chat.read(cx);
        let (key, title) = (chat.key.clone(), chat.title().clone());
        match wish {
            Wish::NewChat => _ = self.open_new(key.machine, key.profile, window, cx),
            Wish::Usage => self.show_page(PageKind::Usage, window, cx),
            Wish::Rename(name) => {
                let chat = ChatRef { key, title };
                self.sidebar.update(cx, |sidebar, cx| sidebar.rename(chat, name, window, cx));
            }
        }
    }

    fn tiles_event(
        &mut self,
        _: &Entity<Tiles>,
        event: &TilesEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TilesEvent::Changed => {
                self.mark_active(cx);
                self.save_chats(cx);
            }
            TilesEvent::Closed(Tab::Room(room)) => self.leave_room(room, cx),
            TilesEvent::Closed(Tab::Routine(routine)) => self.leave_routine(routine, cx),
            TilesEvent::Closed(Tab::Terminal(terminal)) => terminal.update(cx, |it, cx| it.leave(cx)),
            TilesEvent::Closed(Tab::Kanban(_)) => self.count(cx),
            TilesEvent::Closed(Tab::Usage(usage)) => {
                usage.update(cx, |usage, _| usage.closed());
                self.count(cx);
            }
            TilesEvent::Closed(Tab::Today(today)) => {
                today.update(cx, |today, cx| today.set_in_view(false, cx))
            }
            // A message that is on its way still has a place to come back to if it fails, and so has an answer on the side.
            TilesEvent::Closed(Tab::Chat(chat))
                if !chat.read(cx).can_be_kept()
                    && !chat.read(cx).is_sending()
                    && !chat.read(cx).can_hear_aside() =>
            {
                self.leave(chat, cx)
            }
            TilesEvent::Closed(Tab::Chat(chat)) => {
                // Nobody would see what it does there.
                chat.update(cx, |chat, cx| chat.close(cx));
                self.kept.push(chat.clone());
                // An answer on the side would come to nobody.
                let is_needed = |chat: &ChatView| chat.is_sending() || chat.is_asked_aside();
                let oldest = self.kept.iter().position(|chat| !is_needed(chat.read(cx)));
                if let Some(oldest) = oldest.filter(|_| self.kept.len() > MAX_KEPT) {
                    let oldest = self.kept.remove(oldest);
                    self.leave(&oldest, cx);
                }
                self.chats_changed(&chat.read(cx).key.machine.clone(), cx);
            }
            TilesEvent::Dropped(TabRef::Room(room), tile, place) => {
                let room = self.room(room, window, cx);
                self.tiles.update(cx, |tiles, cx| tiles.place(room.into(), *tile, *place, window, cx));
            }
            TilesEvent::Dropped(TabRef::Routine(routine), tile, place) => {
                let routine = self.routine(routine, window, cx);
                self.tiles.update(cx, |tiles, cx| tiles.place(routine.into(), *tile, *place, window, cx));
            }
            // They are in no list.
            TilesEvent::Dropped(TabRef::Page(_) | TabRef::Today(_), ..) => {}
            TilesEvent::Dropped(TabRef::Agent(AgentTab { chat, .. }) | TabRef::Chat(chat), tile, place) => {
                self.inbox.update(cx, |inbox, _| inbox.read_item(&chat.key));
                let open = self.find(&chat.key, cx);
                let chat = open.unwrap_or_else(|| self.new_chat(chat.clone(), None, window, cx));
                self.tiles.update(cx, |tiles, cx| tiles.place(chat.into(), *tile, *place, window, cx));
            }
        }
    }

    fn leave(&mut self, chat: &Entity<ChatView>, cx: &mut Context<Self>) {
        let draft_key = draft_of(chat.read(cx));
        let (key, draft) = chat.update(cx, |chat, cx| chat.leave(cx));
        self.chats_changed(&key.machine, cx);
        if !draft.is_empty() {
            self.drafts.insert(draft_key, draft);
        }
    }

    fn settings_event(
        &mut self,
        _: &Entity<SettingsView>,
        event: &SettingsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SettingsEvent::Saved { machine, session } => {
                self.connect(machine.clone(), Some(session.clone()), cx);
                self.save_machines(cx);
            }
            SettingsEvent::Remove(machine) => self.remove_machine(machine, window, cx),
            SettingsEvent::Removed(id) => {
                let Some(index) = self.hosts.iter().position(|host| host.machine.id == *id) else { return };
                let host = self.hosts.remove(index);
                self.save_machines(cx);
                let deleting = host.machine.delete_password(cx);
                cx.spawn(async move |this, cx| {
                    let Err(error) = deleting.await else { return };
                    let name = &host.machine.name;
                    let problem = format!("The password of {name} is still in the keyring: {error:#}");
                    this.update(cx, |this, cx| {
                        this.problem = Some(problem.into());
                        this.update_settings(cx);
                    })
                    .ok();
                })
                .detach();
                for chat in self.open_chats_of(id, cx) {
                    chat.update(cx, |chat, cx| chat.leave(cx));
                    self.tiles.update(cx, |tiles, cx| tiles.remove(&chat.into(), window, cx));
                }
                for room in self.rooms_of(id, cx) {
                    // Another machine may lead to it too.
                    self.leave_room(&room, cx);
                    self.tiles.update(cx, |tiles, cx| tiles.remove(&room.into(), window, cx));
                }
                self.remove_routines_of(id, window, cx);
                self.remove_terminals_of(id, window, cx);
                self.remove_todays_of(id, window, cx);
                self.name_terminals(cx);
                self.kept.retain(|chat| chat.read(cx).key.machine != *id);
                self.ahead.retain(|ahead| ahead.key.machine != *id);
                self.drafts.retain(|key, _| key.machine != *id);
                Drafts::forget(id, cx);
                Resends::retain(cx, |copy| copy.chat.machine != *id);
                self.sidebar.update(cx, |sidebar, cx| sidebar.remove_machine(id, cx));
                self.agents.update(cx, |agents, cx| agents.remove_machine(id, cx));
                self.inbox.update(cx, |inbox, cx| inbox.remove_machine(id, cx));
                self.groups.update(cx, |groups, cx| groups.remove_machine(id, cx));
                self.routines.update(cx, |routines, cx| routines.remove_machine(id, cx));
                SignIns::of(cx).update(cx, |sign_ins, cx| sign_ins.forget(id, cx));
                self.update_usage(cx);
                self.update_kanban(cx);
                self.update_sign_ins(cx);
            }
            SettingsEvent::ComputerSwitched => self.switch_computer(cx),
            SettingsEvent::Turned(page) => self.settings_page = *page,
            SettingsEvent::Move { machine, skip_check } => {
                self.ask_to_move(machine, *skip_check, window, cx);
            }
            SettingsEvent::Closed => self.leave_page(window, cx, Self::close_settings),
        }
        self.update_settings(cx);
    }

    /// The user chose whether Hermes gets to know this computer.
    fn switch_computer(&mut self, cx: &mut Context<Self>) {
        let is_offered = Preferences::of(cx).offers_computer;
        let ids = self.hosts.iter().map(|host| host.machine.id.clone()).collect::<Vec<_>>();
        for id in ids {
            for chat in self.chats_of(&id, cx) {
                chat.update(cx, |chat, cx| chat.computer_switched(cx));
            }
            let Some((gateway, _)) = self.host(&id).and_then(|host| host.connection.clone()) else {
                continue;
            };
            if is_offered {
                cx.spawn(async move |_, cx| offer_computer(&gateway, cx).await).detach();
                continue;
            }
            withdraw_computer(&gateway);
            self.chats_changed(&id, cx);
        }
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let defaults = self.defaults.clone();
        // What was read before may have changed elsewhere.
        defaults.update(cx, |defaults, _| defaults.reset());
        let is_first = self.hosts.is_empty();
        let needs_user = is_first || self.problem.is_some() || self.hosts.iter().any(|host| host.needs_user);
        // Only there can the user do something about it.
        let page = if needs_user { settings::Page::Machines } else { self.settings_page };
        let settings = cx.new(|cx| SettingsView::new(page, is_first, defaults, window, cx));
        cx.subscribe_in(&settings, window, Self::settings_event).detach();
        self.settings = Some(settings);
        self.update_settings(cx);
        self.update_list(cx);
        cx.notify();
    }

    /// Shows the list and the tiles again, in place of the settings.
    fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings = None;
        self.update_list(cx);
        cx.notify();
    }

    fn update_settings(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = &self.settings else { return };
        let state = |host: &Host| match (&host.connection, &host.problem) {
            (Some(_), _) => MachineState::Connected,
            (None, None) => MachineState::Connecting,
            (None, Some(problem)) => MachineState::Failed(problem.clone()),
        };
        let machines = self.hosts.iter().map(|host| (host.machine.clone(), state(host))).collect();
        let problem = self.problem.clone();
        let has_inbox = self.inbox.read(cx).is_available(false);
        settings.update(cx, |settings, cx| {
            settings.set_machines(machines, problem, self.is_file_broken, cx);
            settings.set_has_inbox(has_inbox, cx);
        });
        self.update_defaults(cx);
    }

    /// Tells the settings which profiles can have a default model, once they show that.
    fn update_defaults(&mut self, cx: &mut Context<Self>) {
        if !self.settings.as_ref().is_some_and(|settings| settings.read(cx).needs_models()) {
            return;
        }
        let choices = self.sidebar.read(cx).choices().into_iter();
        let sources = choices.map(|(machine, name, profiles)| {
            let connection = self.host(&machine).and_then(|host| host.connection.as_ref());
            let session = connection.map(|(_, session)| session.clone());
            defaults::Source { machine, name, session, profiles }
        });
        let sources = sources.collect();
        self.defaults.update(cx, |defaults, cx| defaults.set_sources(sources, cx));
    }

    /// New chats that are there already show the default too.
    fn defaults_event(&mut self, _: Entity<Defaults>, event: &DefaultsEvent, cx: &mut Context<Self>) {
        let DefaultsEvent::Read { machine, profile, catalog } = event;
        for chat in self.chats_of(machine, cx) {
            if chat.read(cx).key.profile == *profile {
                chat.update(cx, |chat, cx| chat.default_changed(catalog, cx));
            }
        }
    }

    fn save_machines(&mut self, cx: &mut Context<Self>) {
        if self.is_file_broken {
            return;
        }
        self.problem = None;
        let saving = store::save_machines(self.hosts.iter().map(|host| host.machine.clone()).collect());
        cx.spawn(async move |this, cx| {
            let Err(error) = saving.await else { return };
            this.update(cx, |this, cx| {
                this.problem = Some(format!("{error:#}").into());
                this.update_settings(cx);
            })
            .ok();
        })
        .detach();
    }

    fn save_chats(&mut self, cx: &mut Context<Self>) {
        self.saving = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let layout = this.read_with(cx, |this, cx| {
                this.tiles.read(cx).layout().clone().filter_map(|tab| match &tab {
                    Tab::Room(room) => Some(TabRef::Room(room.read(cx).to_ref())),
                    Tab::Routine(routine) => {
                        let saved = routine.read(cx).to_ref();
                        (!saved.routine.is_new()).then_some(TabRef::Routine(saved))
                    }
                    Tab::Chat(chat) => {
                        let chat = chat.read(cx);
                        let saved = ChatRef { key: chat.key.clone(), title: chat.title().clone() };
                        (!saved.key.is_new()).then(|| match chat.is_permanent() {
                            true => TabRef::Agent(AgentTab::new(saved)),
                            false => TabRef::Chat(saved),
                        })
                    }
                    // A shell opens only with a click, and never with the app.
                    Tab::Terminal(_) => None,
                    Tab::Kanban(_) => Some(TabRef::Page(PageTab { page: PageKind::Kanban })),
                    Tab::Usage(_) => Some(TabRef::Page(PageTab { page: PageKind::Usage })),
                    Tab::Today(today) => Some(TabRef::Today(TodayTab { today: today.read(cx).of().clone() })),
                })
            });
            if let Ok(layout) = layout {
                store::save_layout(layout);
            }
        });
    }

    /// The tabs that the user sees now. One that was just opened comes with the next frame.
    fn on_screen<'a>(&'a self, cx: &Context<Self>) -> impl Iterator<Item = &'a Tab> + use<'a> {
        let in_view = self.tiles.read(cx).in_view();
        self.drawn.iter().filter(move |tab| in_view.contains(tab))
    }

    /// Takes over what the user sees. This comes with each frame, since many things can hide a chat: the settings, a
    /// dialog, another window, a lost connection, or that it isn't loaded yet.
    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_active = window.is_window_active();
        self.agents.update(cx, |agents, _| agents.set_active(is_active));
        let mut drawn = Vec::new();
        if window.is_window_active() && !self.is_covered(cx) && !window.has_active_dialog(cx) {
            drawn = self.tiles.read(cx).in_view();
            drawn.retain(|tab| match tab {
                Tab::Chat(chat) => chat.read(cx).shows_newest(cx),
                Tab::Room(room) => room.read(cx).is_live(),
                // Nothing in them counts as read or unread.
                Tab::Routine(_) | Tab::Terminal(_) | Tab::Kanban(_) | Tab::Usage(_) | Tab::Today(_) => false,
            });
        }
        if self.drawn != drawn {
            self.drawn = drawn;
            cx.defer_in(window, |this, _, cx| this.mark_active(cx));
        }
    }

    /// Keeps the limits of the plans right that the user sees, while the window is in use.
    fn ask_limits(&self, window: &Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            return;
        }
        if self.sees_page(PageKind::Usage, cx) {
            self.usage.update(cx, |usage, cx| usage.ask_limits(Why::Time, cx));
        }
        if !self.is_covered(cx) {
            let in_view = self.tiles.read(cx).in_view();
            for chat in in_view.iter().filter_map(Tab::chat) {
                chat.update(cx, |chat, cx| chat.ask_limits(Why::Time, cx));
            }
        }
    }

    fn mark_active(&self, cx: &mut Context<Self>) {
        let agent = self.tiles.read(cx).active().and_then(Tab::chat).and_then(|chat| chat.read(cx).agent());
        self.agents.update(cx, |agents, cx| agents.select(agent, cx));
        let tiles = self.tiles.read(cx);
        let (chat, room) = match tiles.active() {
            Some(Tab::Chat(chat)) => (Some(chat.read(cx).key.clone()), None),
            Some(Tab::Room(room)) => (None, Some(room.read(cx).key.clone())),
            Some(Tab::Routine(_) | Tab::Terminal(_) | Tab::Kanban(_) | Tab::Usage(_) | Tab::Today(_))
            | None => (None, None),
        };
        let key_of = |chat: &Entity<ChatView>| chat.read(cx).key.clone();
        let in_view = tiles.in_view().iter().filter_map(Tab::chat).map(key_of).collect();
        let on_screen = self.on_screen(cx).filter_map(Tab::chat).map(key_of).collect();
        let active = tiles.active().and_then(Tab::chat);
        let shown = tiles.in_view();
        let shown =
            active.into_iter().chain(shown.iter().filter_map(Tab::chat).filter(|it| Some(*it) != active));
        let places = shown.map(|chat| chat.read(cx).place()).collect();
        Warnings::of(cx).update(cx, |warnings, cx| warnings.set_in_view(places, cx));
        self.look_at_workers(cx);
        self.mark_rooms(room, cx);
        self.mark_routines(cx);
        self.update_list(cx);
        let key = chat;
        self.inbox.update(cx, |inbox, cx| inbox.select(key.clone(), cx));
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.select(key, cx);
            sidebar.set_in_view(in_view, on_screen, cx);
        });
        self.inbox.update(cx, |inbox, cx| inbox.read_seen(cx));
        for host in &self.hosts {
            self.update_followed(&host.machine.id, cx);
        }
    }

    /// Asks Hermes what it does in all chats, also in those that aren't open here.
    fn ask_statuses(&mut self, id: &SharedString, gateway: Arc<Gateway>, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.iter_mut().find(|host| host.machine.id == *id) else { return };
        let (ask, asked) = async_channel::bounded(1);
        host.ask = ask;
        let id = id.clone();
        host.asking = cx.spawn(async move |this, cx| {
            loop {
                let Ok(profiles) = this.read_with(cx, |this, cx| this.sidebar.read(cx).profiles(&id)) else {
                    return;
                };
                if profiles.is_empty() {
                    // The list is still being read.
                    cx.background_executor().timer(ASK_DELAY).await;
                    continue;
                }
                let answers = profiles.into_iter().map(async |profile| {
                    // After a failure, the profile keeps what was known.
                    let answer =
                        gateway.call("session.active_list", json!({"profile": profile})).await.ok()?;
                    Some((profile, statuses(&answer), resting(&answer)))
                });
                let answers: Vec<_> = join_all(answers).await.into_iter().flatten().collect();
                let is_busy = this.update(cx, |this, cx| {
                    let mut has_missed = false;
                    for chat in this.chats_of(&id, cx) {
                        has_missed |= chat.update(cx, |chat, cx| {
                            let answer = answers.iter().find(|it| it.0 == chat.key.profile);
                            chat.compare(answer.map(|it| &it.2), cx)
                        });
                    }
                    if has_missed {
                        this.renew(&id, cx);
                    }
                    let new = answers.into_iter().map(|(profile, new, _)| (profile, new)).collect();
                    this.update_followed(&id, cx);
                    this.sidebar.update(cx, |sidebar, cx| {
                        sidebar.set_statuses(&id, new, cx);
                        sidebar.is_busy(&id)
                    })
                });
                let Ok(is_busy) = is_busy else { return };
                let pause = if is_busy { BUSY_PAUSE } else { IDLE_PAUSE };
                let mut timer = cx.background_executor().timer(pause).fuse();
                select_biased! {
                    _ = timer => {}
                    result = asked.recv().fuse() => {
                        if result.is_err() {
                            return;
                        }
                        cx.background_executor().timer(ASK_DELAY).await;
                        while asked.try_recv().is_ok() {}
                    }
                }
            }
        });
    }

    /// Asks Hermes what goes on in all chats besides the turns.
    fn ask_work(&mut self, id: &SharedString, gateway: Arc<Gateway>, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.iter_mut().find(|host| host.machine.id == *id) else { return };
        let (ask, asked) = async_channel::bounded(1);
        host.ask_work = ask;
        let id = id.clone();
        host.asking_work = cx.spawn(async move |this, cx| {
            loop {
                let Ok(profiles) = this.read_with(cx, |this, cx| this.sidebar.read(cx).profiles(&id)) else {
                    return;
                };
                if profiles.is_empty() {
                    // The list is still being read.
                    cx.background_executor().timer(ASK_DELAY).await;
                    continue;
                }
                let answers = join_all(profiles.iter().map(|profile| read_overview(&gateway, profile))).await;
                // An older Hermes doesn't know it, and then nothing is known of the chats that aren't open.
                let Some(answers) = answers.into_iter().collect::<Option<Vec<_>>>() else { return };
                let is_busy = this.update(cx, |this, cx| this.take_overviews(&id, profiles, answers, cx));
                let Ok(is_busy) = is_busy else { return };
                cx.background_executor().timer(LEAST_WORK_PAUSE).await;
                let pause = if is_busy { BUSY_WORK_PAUSE } else { IDLE_PAUSE } - LEAST_WORK_PAUSE;
                let mut timer = cx.background_executor().timer(pause).fuse();
                select_biased! {
                    _ = timer => {}
                    result = asked.recv().fuse() => {
                        if result.is_err() {
                            return;
                        }
                        cx.background_executor().timer(ASK_DELAY).await;
                        while asked.try_recv().is_ok() {}
                    }
                }
            }
        });
    }

    /// Takes what goes on in the chats of each profile, if that could be read. Returns whether anything does.
    fn take_overviews(
        &mut self,
        id: &SharedString,
        profiles: Vec<ProfileId>,
        answers: Vec<Option<HashMap<ChatId, Counts>>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(host) = self.hosts.iter_mut().find(|host| host.machine.id == *id) else { return false };
        let mut statuses = HashMap::new();
        for (profile, answer) in profiles.into_iter().zip(answers) {
            host.overviews.take(&profile, answer);
            let chats = host.overviews.of(&profile).into_iter().flatten().map(|(chat, counts)| {
                let status = if counts.subagents > 0 { Status::Working } else { Status::Running };
                (chat.clone(), status)
            });
            let chats: Statuses = chats.collect();
            statuses.insert(profile, chats);
        }
        let is_busy = statuses.values().any(|chats| !chats.is_empty());
        self.compare_work(id, false, cx);
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_work(id, statuses, cx));
        self.update_followed(id, cx);
        is_busy
    }

    /// The chats that this app follows know more, unless they missed something. `is_new` is only for those that
    /// were just opened.
    fn compare_work(&self, id: &SharedString, is_new: bool, cx: &mut Context<Self>) {
        let Some(host) = self.host(id) else { return };
        for chat in self.chats_of(id, cx) {
            let overview = host.overviews.of(&chat.read(cx).key.profile);
            if let Some(overview) = overview.filter(|_| !is_new || chat.read(cx).needs_overview()) {
                chat.update(cx, |chat, cx| chat.compare_work(overview, cx));
            }
        }
    }

    /// Tells the list what the chats say that this app follows.
    fn update_followed(&self, id: &SharedString, cx: &mut Context<Self>) {
        let chats = self.chats_of(id, cx).into_iter();
        let followed = chats.filter_map(|chat| {
            let chat = chat.read(cx);
            Some((chat.key.clone(), (chat.live_status()?, chat.stopped())))
        });
        let followed = followed.collect();
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_followed(id, followed, cx));
    }

    /// A chat was opened, read or left, which may decide what happens with Hermes' requests.
    fn chats_changed(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.route_requests(id, cx);
        self.compare_work(id, true, cx);
        self.update_followed(id, cx);
    }

    /// Gives each request for this computer to its chat, or answers it if there is none. Hermes waits for the
    /// answer, so none may be left out.
    fn route_requests(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.iter_mut().find(|host| host.machine.id == *id) else { return };
        let Some((gateway, _)) = host.connection.clone() else { return };
        let requests = std::mem::take(&mut host.requests);
        if requests.is_empty() {
            return;
        }
        let is_offered = Preferences::of(cx).offers_computer;
        let open = self.open_chats_of(id, cx).len();
        let chats = self.chats_of(id, cx);
        let mut waiting = Vec::new();
        for event in requests {
            let request = &event.payload;
            let route = if is_offered {
                let candidates = chats.iter().enumerate();
                let candidates = candidates.map(|(index, chat)| chat.read(cx).candidate(index < open));
                device::route(request, device::id(), &candidates.collect::<Vec<_>>())
            } else {
                Route::Answer(device::decline(request, device::TURNED_OFF))
            };
            match route {
                Route::Chat(index) => chats[index].update(cx, |chat, cx| chat.serve(event, cx)),
                Route::Wait => waiting.push(event),
                Route::Answer(answer) => {
                    gateway.settle(&RequestId::new(request["id"].as_str().unwrap_or_default()), answer);
                }
            }
        }
        if let Some(host) = self.hosts.iter_mut().find(|host| host.machine.id == *id) {
            host.requests = waiting;
        }
    }

    fn find(&self, key: &ChatKey, cx: &Context<Self>) -> Option<Entity<ChatView>> {
        let agent = self.agent_of(key, cx).map(|(agent, _)| agent);
        self.find_chat(key, agent.as_ref(), cx)
    }

    fn find_chat(
        &self,
        key: &ChatKey,
        agent: Option<&AgentKey>,
        cx: &Context<Self>,
    ) -> Option<Entity<ChatView>> {
        self.tiles.read(cx).chats().into_iter().find(|chat| is_same(chat.read(cx), key, agent))
    }

    fn open_chats_of(&self, machine: &SharedString, cx: &Context<Self>) -> Vec<Entity<ChatView>> {
        let chats = self.tiles.read(cx).chats().into_iter();
        chats.filter(|chat| chat.read(cx).key.machine == *machine).collect()
    }

    /// The chats of a machine, with those that are only kept.
    fn chats_of(&self, machine: &SharedString, cx: &Context<Self>) -> Vec<Entity<ChatView>> {
        let mut chats = self.open_chats_of(machine, cx);
        chats.extend(self.kept.iter().filter(|chat| chat.read(cx).key.machine == *machine).cloned());
        chats
    }

    /// The chats of a machine that a new connection reads and follows.
    fn chats_to_follow(&self, machine: &SharedString, cx: &Context<Self>) -> Vec<Entity<ChatView>> {
        let mut chats = self.open_chats_of(machine, cx);
        // An answer on the side comes only to a chat that is followed.
        let kept = self.kept.iter().filter(|chat| chat.read(cx).key.machine == *machine);
        chats.extend(kept.filter(|chat| chat.read(cx).can_hear_aside()).cloned());
        chats
    }

    /// Takes a kept chat back, to show it again.
    fn take_kept(
        &mut self,
        chat: &ChatRef,
        agent: Option<&AgentKey>,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ChatView>> {
        let index = self.kept.iter().position(|it| is_same(it.read(cx), &chat.key, agent))?;
        let kept = self.kept.remove(index);
        let connection = self.host(&chat.key.machine).and_then(|host| host.connection.clone());
        kept.update(cx, |kept, cx| {
            kept.reopen(cx);
            kept.set_title(chat.title.clone(), cx);
            // Most kept chats don't come back on their own after a lost connection.
            if let Some((gateway, session)) = connection.filter(|_| !kept.is_connected()) {
                kept.connected(gateway, session, cx);
            }
        });
        Some(kept)
    }

    /// Brings the tab of a closed chat back, since its message may not have been sent, and says so. Returns whether it
    /// was closed.
    fn reopen(&mut self, chat: &Entity<ChatView>, cx: &mut Context<Self>) -> bool {
        if !self.kept.contains(chat) {
            return false;
        }
        let closed = ChatRef { key: chat.read(cx).key.clone(), title: chat.read(cx).title().clone() };
        let text =
            format!("Your message in “{}” may not have been sent. Its tab is open again.", closed.title);
        let agent = chat.read(cx).agent();
        let Some(chat) = self.take_kept(&closed, agent.as_ref(), cx) else { return false };
        self.tiles.update(cx, |tiles, cx| tiles.open_behind(chat.into(), cx));
        self.sidebar.update(cx, |sidebar, cx| sidebar.tell_user(text, cx));
        true
    }

    fn host(&self, id: &SharedString) -> Option<&Host> {
        self.hosts.iter().find(|host| host.machine.id == *id)
    }

    /// Reads the newest messages of a chat that the user may open next, unless they are here already.
    fn read_ahead(&mut self, key: ChatKey, cx: &mut Context<Self>) -> Option<Task<()>> {
        let is_here = |chat: &Entity<ChatView>| chat.read(cx).key == key;
        if self.kept.iter().any(is_here) || self.tiles.read(cx).chats().iter().any(is_here) {
            return None;
        }
        let updated_at = self.sidebar.read(cx).updated_at(&key);
        if self.ahead.iter().any(|ahead| ahead.key == key && ahead.updated_at == updated_at) {
            return None;
        }
        let (gateway, _) = self.host(&key.machine)?.connection.clone()?;
        self.ahead.retain(|ahead| ahead.key != key);
        self.ahead.push(Ahead { key: key.clone(), updated_at, chat: None });
        if self.ahead.len() > MAX_AHEAD {
            self.ahead.remove(0);
        }
        let window = self.window;
        Some(cx.spawn(async move |this, cx| {
            let page = Page::read_ahead(&gateway, &key).await;
            let finish = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                let Some(index) = this.ahead.iter().position(|ahead| ahead.key == key) else { return };
                let Ok(page) = page else {
                    // Opening the chat says what is wrong.
                    this.ahead.remove(index);
                    return;
                };
                // The user may have opened it meanwhile.
                let kept = this.kept.iter().find(|chat| chat.read(cx).key == key).cloned();
                if let Some(chat) = this.find(&key, cx).or(kept) {
                    this.ahead.remove(index);
                    return chat.update(cx, |chat, cx| chat.preview(page, cx));
                }
                // Its title is set when it is opened.
                let chat = this.make_chat(ChatRef { key, title: SharedString::default() }, window, cx);
                chat.update(cx, |chat, cx| chat.preview(page, cx));
                this.ahead[index].chat = Some(chat);
            };
            window.update(cx, |_, window, cx| this.update(cx, |this, cx| finish(this, window, cx)).ok()).ok();
        }))
    }

    /// Reads the most recent chats ahead, one after another, once for each connection.
    fn read_recent_ahead(&mut self, cx: &mut Context<Self>) {
        let mut keys = Vec::new();
        for host in &mut self.hosts {
            if host.is_read_ahead || host.connection.is_none() {
                continue;
            }
            let recent = self.sidebar.read(cx).recent(&host.machine.id, READ_AHEAD);
            host.is_read_ahead = !recent.is_empty();
            keys.push(recent);
        }
        for keys in keys.into_iter().filter(|keys| !keys.is_empty()) {
            cx.spawn(async move |this, cx| {
                for key in keys {
                    match this.update(cx, |this, cx| this.read_ahead(key, cx)) {
                        Ok(Some(reading)) => reading.await,
                        Ok(None) => {}
                        Err(_) => return,
                    }
                }
            })
            .detach();
        }
    }

    /// If it is the one chat of an agent, that is `agent`, unless only the id of the chat says so.
    fn new_chat(
        &mut self,
        mut chat: ChatRef,
        mut agent: Option<AgentKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ChatView> {
        files::look(cx);
        if let Some((known, name)) = self.agent_of(&chat.key, cx) {
            (agent, chat.title) = (Some(known), name);
        }
        if let Some(kept) = self.take_kept(&chat, agent.as_ref(), cx) {
            return kept;
        }
        let talk = agent.as_ref().map(|agent| self.talk_of(agent, cx));
        let draft_key = agent.as_ref().map_or_else(|| chat.key.clone(), agents::draft_key);
        let draft = self.drafts.remove(&draft_key);
        let ahead = self.ahead.iter().position(|ahead| ahead.key == chat.key && ahead.chat.is_some());
        let host = self.hosts.iter().find(|host| host.machine.id == chat.key.machine);
        let connection = host.and_then(|host| host.connection.clone());
        let problem = host.and_then(|host| host.problem.clone());
        let title = chat.title.clone();
        let chat = match ahead.and_then(|index| self.ahead.remove(index).chat) {
            Some(ready) => ready,
            None => self.make_chat(chat, window, cx),
        };
        chat.update(cx, |chat, cx| {
            match talk {
                Some(talk) => chat.set_permanent(title, &talk, cx),
                None => chat.set_title(title, cx),
            }
            if let Some(draft) = draft {
                chat.set_unsent(draft, window, cx);
            }
            if !chat.is_permanent() {
                chat.restore_task(window, cx);
            }
            match connection {
                Some((gateway, session)) => chat.connected(gateway, session, cx),
                None => chat.disconnected(problem, cx),
            }
            if self.sidebar.read(cx).is_leaving(&chat.key) {
                chat.hold(true, cx);
            }
        });
        chat
    }

    fn make_chat(&mut self, chat: ChatRef, window: &mut Window, cx: &mut Context<Self>) -> Entity<ChatView> {
        let chat = cx.new(|cx| ChatView::new(chat, window, cx));
        cx.subscribe_in(&chat, window, |this, chat, event, window, cx| {
            let text = match event {
                ChatEvent::Wants(wish) => return this.grant(wish, chat, window, cx),
                ChatEvent::Created => {
                    if chat.read(cx).is_permanent() {
                        this.agents.read(cx).outdate(&chat.read(cx).key.machine);
                    }
                    this.mark_active(cx);
                    return this.save_chats(cx);
                }
                ChatEvent::Sent => {
                    let key = chat.read(cx).key.clone();
                    return this.sidebar.update(cx, |sidebar, cx| sidebar.opened(&key, cx));
                }
                ChatEvent::OpenRoutine(routine) => return this.open_routine(routine, window, cx),
                ChatEvent::OpenChat(chat) => return this.open(chat, window, cx),
                ChatEvent::AskAboutTask(task) => return this.ask_about_task(task, Some(chat), window, cx),
                ChatEvent::RoutinesChanged => {
                    let machine = chat.read(cx).key.machine.clone();
                    return this.routines.update(cx, |routines, cx| routines.routines_changed(&machine, cx));
                }
                // An open chat says it itself.
                ChatEvent::NotSent if !this.reopen(chat, cx) => return,
                ChatEvent::NotSent => "Your message may not have been sent.",
                ChatEvent::Changed => {
                    // The tab shows some of it.
                    this.tiles.update(cx, |_, cx| cx.notify());
                    let machine = chat.read(cx).key.machine.clone();
                    return this.chats_changed(&machine, cx);
                }
                ChatEvent::Finished if chat.read(cx).status() == Status::Working => {
                    "Hermes answered, and its subagents go on."
                }
                ChatEvent::Finished => "Hermes is done.",
                ChatEvent::Failed if chat.read(cx).stopped() == Some("Limit") => "Hermes reached a limit.",
                ChatEvent::Failed => "Hermes ran into an error.",
                ChatEvent::Asks => "Hermes needs your answer.",
                ChatEvent::AsksForComputer(id) => {
                    Self::remind(chat, id.clone(), window, cx);
                    ASKS_FOR_COMPUTER
                }
                ChatEvent::AnsweredAside => "Hermes is done with your question on the side.",
            };
            if is_told(event, window.is_window_active(), this.is_in_view(chat, cx)) {
                this.notify_of(chat, text, cx);
            }
        })
        .detach();
        chat
    }

    /// Tells the user once more about a question for this computer, if it still waits then and nobody sees it.
    fn remind(chat: &Entity<ChatView>, id: RequestId, window: &mut Window, cx: &mut Context<Self>) {
        let chat = chat.downgrade();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(REMINDER).await;
            this.update_in(cx, |this, window, cx| {
                let Some(chat) = chat.upgrade().filter(|chat| chat.read(cx).is_asked(&id)) else { return };
                let event = ChatEvent::AsksForComputer(id);
                if is_told(&event, window.is_window_active(), this.is_in_view(&chat, cx)) {
                    this.notify_of(&chat, ASKS_FOR_COMPUTER, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn notify_of(&mut self, chat: &Entity<ChatView>, text: &str, cx: &mut Context<Self>) {
        let (tag, title) = (tag(chat.read(cx).key.parts()), chat.read(cx).title().clone());
        self.notify(tag, title, text, cx);
    }

    fn is_in_view(&self, chat: &Entity<ChatView>, cx: &App) -> bool {
        !self.is_covered(cx) && self.tiles.read(cx).in_view().iter().any(|tab| tab.chat() == Some(chat))
    }

    /// Shows a notification. The lock screen may show it, so one of a chat or a group says nothing of what Hermes
    /// wrote.
    fn notify(&mut self, tag: SharedString, title: SharedString, text: &str, cx: &mut Context<Self>) {
        cx.show_system_notification(SystemNotification {
            tag: tag.clone(),
            title,
            body: text.to_owned().into(),
            actions: Vec::new(),
        });
        self.notified.insert(tag);
    }

    /// Shows the result, or else the chat or the group whose notification the user clicked, if it is still open.
    fn show_notified(&mut self, notified: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_announced(notified, window, cx) {
            return;
        }
        let is_notified = |chat: &&Entity<ChatView>| tag(chat.read(cx).key.parts()) == *notified;
        let open = self
            .tiles
            .read(cx)
            .layout()
            .tabs()
            .find(|tab| tab.key(cx).is_some_and(|key| tag(key) == *notified))
            .cloned();
        if let Some(tab) = open {
            self.tiles.update(cx, |tiles, cx| tiles.show(&tab, window, cx));
        } else if let Some(chat) = self.kept.iter().find(is_notified) {
            let (chat, agent) = (chat.read(cx), chat.read(cx).agent());
            let chat = ChatRef { key: chat.key.clone(), title: chat.title().clone() };
            let Some(chat) = self.take_kept(&chat, agent.as_ref(), cx) else { return };
            self.tiles.update(cx, |tiles, cx| tiles.open(chat.into(), window, cx));
        } else {
            return;
        }
        self.close_settings(cx);
    }

    fn wake_all(&self) {
        for host in &self.hosts {
            host.wake.try_send(()).ok();
        }
    }

    fn set_needs_user(&mut self, id: &SharedString, needs_user: bool) {
        if let Some(host) = self.hosts.iter_mut().find(|host| host.machine.id == *id) {
            host.needs_user = needs_user;
        }
    }

    fn connected(
        &mut self,
        id: &SharedString,
        gateway: Arc<Gateway>,
        session: Session,
        cx: &mut Context<Self>,
    ) {
        if let Some(host) = self.hosts.iter_mut().find(|host| host.machine.id == *id) {
            host.problem = None;
            host.needs_user = false;
            host.connection = Some((gateway.clone(), session.clone()));
        }
        for chat in self.chats_to_follow(id, cx) {
            chat.update(cx, |chat, cx| chat.connected(gateway.clone(), session.clone(), cx));
        }
        for room in self.rooms_of(id, cx) {
            room.update(cx, |room, cx| room.connected(gateway.clone(), session.clone(), cx));
        }
        for terminal in self.terminals_of(id, cx) {
            terminal.update(cx, |terminal, cx| terminal.connected(session.clone(), cx));
        }
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_gateway(id, Some(gateway.clone()), cx));
        self.agents.update(cx, |agents, cx| agents.set_connection(id, Some(session.clone()), cx));
        self.inbox
            .update(cx, |inbox, cx| inbox.set_connection(id, Some((gateway.clone(), session.clone())), cx));
        self.groups
            .update(cx, |groups, cx| groups.set_connection(id, Some((gateway.clone(), session.clone())), cx));
        self.routines.update(cx, |routines, cx| routines.set_session(id, Some(session), cx));
        self.update_usage(cx);
        self.update_kanban(cx);
        self.update_sign_ins(cx);
        self.ask_statuses(id, gateway.clone(), cx);
        self.ask_work(id, gateway, cx);
        self.read_recent_ahead(cx);
        self.update_settings(cx);
    }

    fn disconnected(&mut self, id: &SharedString, problem: Option<SharedString>, cx: &mut Context<Self>) {
        if let Some(host) = self.hosts.iter_mut().find(|host| host.machine.id == *id) {
            host.connection = None;
            host.problem = problem.clone();
            host.asking = Task::ready(());
            host.asking_work = Task::ready(());
            host.overviews = Overviews::default();
            // Hermes doesn't wait for them any more.
            host.requests.clear();
            host.renewal.stop();
        }
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.clear_statuses(id, cx);
            sidebar.set_gateway(id, None, cx);
        });
        self.agents.update(cx, |agents, cx| agents.set_connection(id, None, cx));
        self.inbox.update(cx, |inbox, cx| inbox.set_connection(id, None, cx));
        self.groups.update(cx, |groups, cx| groups.set_connection(id, None, cx));
        self.routines.update(cx, |routines, cx| routines.set_session(id, None, cx));
        self.update_usage(cx);
        self.update_kanban(cx);
        self.update_sign_ins(cx);
        for room in self.rooms_of(id, cx) {
            room.update(cx, |room, cx| room.disconnected(problem.clone(), cx));
        }
        for chat in self.chats_of(id, cx) {
            chat.update(cx, |chat, cx| chat.disconnected(problem.clone(), cx));
        }
        self.update_settings(cx);
    }

    fn receive(&mut self, id: &SharedString, events: Vec<Event>, cx: &mut Context<Self>) {
        let is_listed =
            |kind: &str| matches!(kind, "sessions.changed" | "message.start" | "message.complete");
        if events.iter().any(|event| is_listed(&event.kind)) {
            self.sidebar.update(cx, |sidebar, cx| sidebar.update_soon(id, cx));
            if let Some(host) = self.host(id) {
                host.ask.try_send(()).ok();
                host.ask_work.try_send(()).ok();
            }
        }
        self.sidebar.update(cx, |sidebar, _| sidebar.heard(id, &events));
        self.agents_heard(id, &events, cx);
        for event in events.iter().filter(|event| event.kind == "sessions.changed") {
            self.sidebar.update(cx, |sidebar, _| sidebar.changed(id, &event.payload));
            self.inbox.update(cx, |inbox, cx| inbox.update_soon(id, &event.payload, cx));
            self.routines.update(cx, |routines, cx| routines.chats_changed(id, &event.payload, cx));
        }
        if events.iter().any(|event| event.kind == "cron.changed" || event.is_about_routines()) {
            self.routines.update(cx, |routines, cx| routines.routines_changed(id, cx));
        }
        self.rooms_changed(id, &events, cx);
        if events.iter().any(|event| event.kind == "projects.changed") {
            self.sidebar.update(cx, |sidebar, cx| sidebar.read_projects(id, cx));
        }
        for event in events.iter().filter(|event| event.kind == "provider.auth.changed") {
            SignIns::of(cx).update(cx, |sign_ins, cx| sign_ins.heard(id, &event.payload, cx));
        }
        // A request comes after what happened before it, so the order stays.
        let is_request = |event: &Event| event.kind == REQUEST && device::is_request(&event.payload);
        for events in events.chunk_by(|event, next| !is_request(event) && !is_request(next)) {
            if let [event] = events
                && is_request(event)
            {
                if let Some(host) = self.hosts.iter_mut().find(|host| host.machine.id == *id) {
                    host.requests.push(event.clone());
                }
                self.route_requests(id, cx);
                continue;
            }
            self.forget_requests(id, events);
            for chat in self.chats_of(id, cx) {
                chat.update(cx, |chat, cx| chat.receive(events, cx));
            }
        }
        self.update_followed(id, cx);
    }

    /// Hermes took some requests back, or gave up on them.
    fn forget_requests(&mut self, id: &SharedString, events: &[Event]) {
        let Some(host) = self.hosts.iter_mut().find(|host| host.machine.id == *id) else { return };
        for event in events.iter().filter(|event| event.kind == "request.cancel") {
            host.requests.retain(|request| request.payload["id"] != event.payload["id"]);
        }
    }
}

/// Whether the user gets a notification of what happened in a chat.
fn is_told(event: &ChatEvent, is_window_active: bool, is_in_view: bool) -> bool {
    // Somebody waits for these, and the list says it too quietly or not at all.
    let is_urgent =
        matches!(event, ChatEvent::Asks | ChatEvent::AsksForComputer(_) | ChatEvent::AnsweredAside);
    !is_window_active || is_urgent && !is_in_view
}

/// What Hermes does in its chats, from the answer of `session.active_list`.
fn statuses(answer: &Value) -> Statuses {
    let chats = answer["sessions"].as_array().into_iter().flatten();
    let status = |chat: &Value| match chat["status"].as_str()? {
        "waiting" => Some(Status::Waiting),
        "starting" | "working" | "streaming" => Some(Status::Working),
        _ => None,
    };
    chats.filter_map(|chat| Some((ChatId::new(chat["session_key"].as_str()?), status(chat)?))).collect()
}

/// The chats of which the same answer says that nothing runs or waits in them. Hermes leaves out some chats, and all of
/// them while it restarts a profile, so nothing is known of a missing one.
fn resting(answer: &Value) -> HashSet<ChatId> {
    let chats = answer["sessions"].as_array().into_iter().flatten();
    let chats = chats.filter(|chat| chat["status"] == "idle");
    chats.filter_map(|chat| Some(ChatId::new(chat["session_key"].as_str()?))).collect()
}

/// Reads what goes on in the chats of a profile besides their turns. There is none if Hermes is too old for it,
/// and none inside if that failed.
async fn read_overview(gateway: &Gateway, profile: &ProfileId) -> Option<Option<HashMap<ChatId, Counts>>> {
    match gateway.call("subagent.roster", json!({"profile": profile})).await {
        Ok(answer) => Some(Some(work::overview(&answer))),
        Err(error) => (!gateway::is_unknown(&error)).then_some(None),
    }
}

/// Tells Hermes about this computer, or that the user doesn't want that. The chats can do without it, and so
/// without its errors.
async fn offer_computer(gateway: &Gateway, cx: &mut AsyncApp) {
    if !device::is_supported() || gateway.offer() == Offer::TooOld {
        return;
    }
    let is_wanted = |cx: &mut AsyncApp| cx.update(|cx| Preferences::of(cx).offers_computer);
    let id = cx.background_spawn(async { device::id() }).await;
    if !is_wanted(cx) {
        return withdraw_computer(gateway);
    }
    let change = gateway.change_offer();
    let description = cx.background_spawn(async move { device::description(id) }).await;
    // The user may have changed it meanwhile, here and below.
    if !gateway.is_latest(change) {
        return;
    }
    if !is_wanted(cx) {
        return withdraw_computer(gateway);
    }
    let Ok(description) = description else { return };
    let result = gateway.call("client.capabilities", json!({"device": description})).await;
    if !is_wanted(cx) {
        withdraw_computer(gateway);
    } else if result.is_ok() {
        gateway.offer_made(change);
    }
}

/// Tells Hermes that it can't use this computer. That names only its id, so that Hermes can say why.
fn withdraw_computer(gateway: &Gateway) {
    if gateway.offer() != Offer::TooOld {
        gateway.change_offer();
        gateway.tell("client.capabilities", json!({"device": device::farewell(device::id())}));
    }
}

/// Names a chat's notification.
fn tag((machine, profile, id): Parts) -> SharedString {
    format!("{machine}/{profile}/{id}").into()
}

/// What the task needs that keeps one machine connected. The task ends when the machine is removed.
struct Connection {
    machine: Machine,
    woken: Receiver<()>,
}

impl Connection {
    async fn keep(self, this: WeakEntity<Workspace>, session: Option<Session>, cx: &mut AsyncApp) {
        let id = &self.machine.id;
        let session = match session {
            Some(session) => session,
            None => loop {
                let password = cx.update(|cx| self.machine.read_password(cx)).await;
                match password {
                    Ok(password) => break Session::new(self.machine.config(password), None),
                    Err(error) => {
                        let problem = SharedString::from(format!("{error:#}"));
                        let show = |this: &mut Workspace, cx: &mut Context<Workspace>| {
                            this.sidebar.update(cx, |it, cx| it.set_error(id, problem.clone(), cx));
                            this.disconnected(id, Some(problem), cx);
                            this.set_needs_user(id, true);
                        };
                        // The user may have to unlock the keyring, so only the user tries again.
                        if this.update(cx, show).is_err() || self.woken.recv().await.is_err() {
                            return;
                        }
                    }
                }
            },
        };
        let show = |this: &mut Workspace, cx: &mut Context<Workspace>| {
            this.sidebar.update(cx, |sidebar, cx| sidebar.set_session(id, session.clone(), cx));
        };
        if this.update(cx, show).is_err() {
            return;
        }
        let mut tries = 0;
        loop {
            let result = self.follow(&this, &session, &mut tries, cx).await;
            let is_refused = result.as_ref().is_err_and(|error| error.is::<Refusal>());
            let problem = result.err().map(|error| SharedString::from(error.to_string()));
            let show = |this: &mut Workspace, cx: &mut Context<Workspace>| {
                this.disconnected(id, problem, cx);
                this.set_needs_user(id, is_refused);
                this.host(id).is_some_and(|host| host.renewal.next.is_some())
            };
            match this.update(cx, show) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(_) => return,
            }
            let pause = Duration::from_secs(PAUSES[tries.min(PAUSES.len() - 1)]);
            tries += 1;
            while self.woken.try_recv().is_ok() {}
            let mut timer = cx.background_executor().timer(pause).fuse();
            select_biased! {
                _ = timer => {}
                result = self.woken.recv().fuse() => if result.is_err() { return },
            }
        }
    }

    /// Connects, unless there is a connection already, and returns when it ends.
    async fn follow(
        &self,
        this: &WeakEntity<Workspace>,
        session: &Session,
        tries: &mut usize,
        cx: &mut AsyncApp,
    ) -> Result<()> {
        let id = &self.machine.id;
        let Line { gateway, events } = match this.update(cx, |this, _| this.take_next(id))? {
            Some(line) => line,
            None => renew::open(session, cx).await?,
        };
        *tries = 0;
        this.update(cx, |this, cx| this.connected(id, gateway, session.clone(), cx))?;
        while let Ok(event) = events.recv().await {
            // Text arrives in many small events, and one update draws all that are here.
            let mut batch = vec![event];
            while let Ok(event) = events.try_recv() {
                batch.push(event);
            }
            this.update(cx, |this, cx| this.receive(id, batch, cx))?;
        }
        Ok(())
    }
}

impl Workspace {
    /// The list of a section, and its edge for resizing.
    fn list(&self, section: Section, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let width = self.sidebar.read(cx).width(window);
        // A cached view is drawn again only when it changes. It can't measure itself, so it needs a size.
        let list_style = StyleRefinement::default().flex_none().h_full().w(width);
        let edge = self.sidebar.update(cx, |sidebar, cx| sidebar.edge(theme, cx));
        let page = match section {
            Section::Agents => self.agents.clone().cached(list_style).into_any_element(),
            Section::Chats => self.sidebar.clone().cached(list_style).into_any_element(),
            Section::Groups => self.groups.clone().cached(list_style).into_any_element(),
            Section::Routines => self.routines.clone().cached(list_style).into_any_element(),
            Section::Inbox => self.inbox.clone().cached(list_style).into_any_element(),
        };
        // A chat or a group can also be changed while its list isn't there to say what didn't work.
        let of_chats = (section != Section::Chats)
            .then(|| self.sidebar.update(cx, |sidebar, cx| sidebar.notice(theme, cx)));
        let of_groups = (section != Section::Groups)
            .then(|| self.groups.update(cx, |groups, cx| groups.change_notice(theme, cx)));
        let list = div()
            .w(width)
            .h_full()
            .flex()
            .flex_col()
            .bg(theme.panel)
            .child(div().flex_1().min_h_0().child(page))
            .children(of_chats.flatten())
            .children(of_groups.flatten())
            .children(sign_in_notices(self.hosts.len() > 1, theme, window, cx));
        div().relative().flex_none().h_full().child(list).child(edge)
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.look(window, cx);
        let theme = Theme::of(cx);
        let is_resizing = self.sidebar.read(cx).is_resizing();
        let list = self.listed(cx).map(|section| self.list(section, theme, window, cx));
        div()
            .size_full()
            .flex()
            .bg(theme.background)
            .text_sm()
            .text_color(theme.text)
            .when(is_resizing, |root| root.cursor_col_resize())
            // The pointer leaves the sidebar while its edge is dragged, so the whole window listens.
            .on_mouse_move(cx.listener(|this, event, window, cx| {
                this.sidebar.update(cx, |sidebar, cx| sidebar.resize(event, window, cx));
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.sidebar.update(cx, |it, cx| it.stop_resizing(cx))),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.sidebar.update(cx, |it, cx| it.stop_resizing(cx))),
            )
            .child(self.rail(theme, cx))
            .children(list)
            .child(div().flex_1().min_w_0().h_full().map(|side| match &self.settings {
                Some(settings) => side.child(settings.clone()),
                None => side.child(self.tiles.clone()),
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn only_a_chat_that_hermes_names_rests() {
        let chat = |id: &str, status: &str| json!({"id": id, "session_key": id, "status": status});
        let all = ["idle", "working", "waiting", "starting"].map(|status| chat(status, status));
        assert_eq!(resting(&json!({"sessions": all})), HashSet::from([ChatId::new("idle")]));
        assert!(resting(&json!({"sessions": []})).is_empty() && resting(&json!({})).is_empty());
    }

    #[test]
    fn a_question_is_told_unless_its_chat_is_seen() {
        let urgent = [ChatEvent::Asks, ChatEvent::AsksForComputer("srq-1".into()), ChatEvent::AnsweredAside];
        for event in urgent {
            assert!(is_told(&event, true, false), "another chat is in view");
            assert!(!is_told(&event, true, true));
            assert!(is_told(&event, false, true) && is_told(&event, false, false));
        }
        for event in [ChatEvent::Finished, ChatEvent::Failed, ChatEvent::NotSent] {
            assert!(!is_told(&event, true, false) && !is_told(&event, true, true));
            assert!(is_told(&event, false, true) && is_told(&event, false, false));
        }
    }

    #[test]
    fn no_key_does_two_things() {
        for is_mac in [false, true] {
            let keys = keys(is_mac);
            assert_eq!(HashSet::from(keys).len(), keys.len());
            keys.iter().for_each(|key| _ = KeyBinding::new(key, Find, None));
        }
    }

    #[test]
    fn a_terminal_leaves_the_app_a_way_out() {
        for is_mac in [false, true] {
            let (app, mut all) = (keys(is_mac), keys(is_mac).to_vec());
            all.extend(terminal_keys(is_mac));
            if !is_mac {
                all.extend(WITH_SHIFT);
            }
            assert_eq!(HashSet::<&str>::from_iter(all.iter().copied()).len(), all.len());
            // What the shell takes has another key, and nothing else is taken from the app.
            assert!(
                !KEYS_OF_A_SHELL
                    .iter()
                    .any(|key| terminal_keys(is_mac).contains(key) || WITH_SHIFT.contains(key))
            );
            let left = app.iter().filter(|key| !KEYS_OF_A_SHELL.contains(key)).count();
            assert_eq!(left, if is_mac { 7 } else { 3 });
        }
        KEYS_OF_A_SHELL.iter().for_each(|key| _ = KeyBinding::new(key, NoAction, Some(terminal::CONTEXT)));
    }
}
