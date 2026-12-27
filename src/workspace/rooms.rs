//! The groups in the tiles. A group is one thing, even if two connections lead to it, so only its id names it.

use super::{Workspace, tag};
use crate::{
    chat::ChatKey,
    files::{self, Copies},
    groups::{
        Groups, GroupsEvent, ask_to_delete,
        rooms::{RoomKey, RoomRef},
    },
    ids::{ChatId, ProfileId},
    room::{RoomEvent, RoomView},
    tiles::Tab,
    transcript::Event,
    voice::Dictates,
};
use gpui::{App, Context, Entity, SharedString, Window, prelude::*};

/// Names the draft of a group, however the group was found.
pub(super) fn draft_key(room: &RoomKey) -> ChatKey {
    ChatKey {
        machine: SharedString::default(),
        profile: ProfileId::default(),
        id: ChatId::new(room.id.text()),
    }
}

impl Workspace {
    pub(super) fn groups_event(
        &mut self,
        _: &Entity<Groups>,
        event: &GroupsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            GroupsEvent::Open(room) => self.open_room(room, window, cx),
            GroupsEvent::Refresh => self.wake_all(),
            GroupsEvent::Delete(room) => {
                let has_said = self.has_said(&room.room, cx);
                ask_to_delete(&self.groups, room, has_said, window, cx);
            }
            // The room itself shows it.
            GroupsEvent::Sending(_) => {}
            // The room and the list show the rest.
            GroupsEvent::Changed(_) | GroupsEvent::Noticed => cx.notify(),
            GroupsEvent::Deleted(key) => self.room_deleted(key, window, cx),
            // The rooms show the names of machines, and whether these are connected.
            GroupsEvent::MachinesChanged => {
                self.tiles.read(cx).rooms().iter().for_each(|room| room.update(cx, |_, cx| cx.notify()));
            }
        }
    }

    /// The user knows that a group is gone, so its tab goes without a word.
    fn room_deleted(&mut self, key: &RoomKey, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.tiles.read(cx).rooms().into_iter().find(|room| room.read(cx).key.id == key.id);
        if let Some(room) = open {
            // The question said that this is lost.
            room.update(cx, |room, cx| drop(room.leave(cx)));
            let tag = tag(room.read(cx).key.parts());
            if self.notified.remove(&tag) {
                cx.dismiss_system_notification(&tag).detach();
            }
            self.tiles.update(cx, |tiles, cx| tiles.remove(&room.into(), window, cx));
        }
        self.drafts.remove(&draft_key(key));
        Copies::group_left(&key.id, cx);
        cx.notify();
    }

    /// Shows a group, in a new tab if it isn't open.
    fn open_room(&mut self, room: &RoomRef, window: &mut Window, cx: &mut Context<Self>) {
        self.wake_all();
        self.close_settings(cx);
        let tab = Tab::Room(self.room(room, window, cx));
        let is_open = self.tiles.read(cx).layout().tabs().any(|it| *it == tab);
        self.tiles.update(cx, |tiles, cx| match is_open {
            true => tiles.show(&tab, window, cx),
            false => tiles.open(tab, window, cx),
        });
    }

    /// The view of a group, which may be open already.
    pub(super) fn room(
        &mut self,
        room: &RoomRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RoomView> {
        let open = self.tiles.read(cx).rooms().into_iter().find(|it| it.read(cx).key.id == room.room.id);
        let Some(open) = open else { return self.new_room(room.clone(), window, cx) };
        let is_lost = self.host(&open.read(cx).key.machine).is_none_or(|host| host.connection.is_none());
        if open.read(cx).key != room.room && is_lost {
            open.update(cx, |open, cx| open.move_to(room.room.clone(), cx));
            self.connect_room(&open, cx);
        }
        open
    }

    pub(super) fn new_room(
        &mut self,
        room: RoomRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RoomView> {
        files::look(cx);
        let draft = self.drafts.remove(&draft_key(&room.room));
        let groups = self.groups.clone();
        let room = cx.new(|cx| RoomView::new(room, groups, window, cx));
        cx.subscribe_in(&room, window, |this, room, event, window, cx| {
            let text = match event {
                RoomEvent::Changed => {
                    // The tab shows some of it, and is saved with its title.
                    this.tiles.update(cx, |_, cx| cx.notify());
                    return this.save_chats(cx);
                }
                RoomEvent::Finished => "The agents are done.",
                RoomEvent::Asks => "An agent needs your answer.",
            };
            if !window.is_window_active() {
                let (tag, title) = (tag(room.read(cx).key.parts()), room.read(cx).title().clone());
                this.notify(tag, title, text, cx);
            }
        })
        .detach();
        if let Some(draft) = draft {
            room.update(cx, |room, cx| room.set_draft(draft, window, cx));
        }
        self.connect_room(&room, cx);
        room
    }

    fn connect_room(&self, room: &Entity<RoomView>, cx: &mut Context<Self>) {
        let host = self.host(&room.read(cx).key.machine);
        let connection = host.and_then(|host| host.connection.clone());
        let problem = host.and_then(|host| host.problem.clone());
        room.update(cx, |room, cx| match connection {
            Some((gateway, session)) => room.connected(gateway, session, cx),
            None if host.is_none() => room.lose("Its machine isn't in this app any more.", cx),
            None => room.disconnected(problem, cx),
        });
    }

    /// A message that is on its way goes on without the view.
    pub(super) fn leave_room(&mut self, room: &Entity<RoomView>, cx: &mut Context<Self>) {
        let (key, draft) = room.update(cx, |room, cx| (room.key.clone(), room.leave(cx)));
        if !draft.is_empty() {
            self.drafts.insert(draft_key(&key), draft);
        }
    }

    /// Whether the user said something in a group that isn't written down yet, also if its tab is closed.
    fn has_said(&self, room: &RoomKey, cx: &App) -> bool {
        let open = self.tiles.read(cx).rooms().into_iter().find(|it| it.read(cx).key.id == room.id);
        open.is_some_and(|room| room.read(cx).has_words())
            || self.drafts.get(&draft_key(room)).is_some_and(|draft| draft.title_if_said().is_some())
    }

    pub(super) fn rooms_of(&self, machine: &SharedString, cx: &Context<Self>) -> Vec<Entity<RoomView>> {
        let rooms = self.tiles.read(cx).rooms().into_iter();
        rooms.filter(|room| room.read(cx).key.machine == *machine).collect()
    }

    /// Tells the groups which of them are open, since these ask for themselves, and which the user sees.
    pub(super) fn mark_rooms(&self, active: Option<RoomKey>, cx: &mut Context<Self>) {
        let tiles = self.tiles.read(cx);
        let rooms = tiles.rooms();
        let in_view: Vec<_> = tiles.in_view().iter().filter_map(Tab::room).cloned().collect();
        let ids = |rooms: &[Entity<RoomView>]| rooms.iter().map(|it| it.read(cx).key.id.clone()).collect();
        let on_screen: Vec<_> = self.on_screen(cx).filter_map(Tab::room).cloned().collect();
        let (open, seen) = (ids(&rooms), ids(&on_screen));
        self.groups.update(cx, |groups, cx| groups.set_open(active, open, seen, cx));
        for room in rooms {
            let is_in_view = in_view.contains(&room);
            room.update(cx, |room, _| room.set_in_view(is_in_view));
        }
    }

    /// Hermes says that groups changed.
    pub(super) fn rooms_changed(&self, id: &SharedString, events: &[Event], cx: &mut Context<Self>) {
        for event in events.iter().filter(|event| event.kind == "groups.changed") {
            self.groups.update(cx, |groups, _| groups.update_soon(id, &event.payload));
            self.rooms_of(id, cx).iter().for_each(|room| room.read(cx).receive(&event.payload));
        }
    }
}
