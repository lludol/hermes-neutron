//! The routines in the tiles. One that was closed with changes that weren't saved comes back as it was.

use super::Workspace;
use crate::{
    ids::{ProfileId, RoutineId},
    routine::{RoutineEvent, RoutineView},
    routines::RoutineKey,
    routines::{RoutineRef, Routines, RoutinesEvent},
    tiles::Tab,
};
use gpui::{Context, Entity, SharedString, Window, prelude::*};

impl Workspace {
    pub(super) fn routines_event(
        &mut self,
        _: &Entity<Routines>,
        event: &RoutinesEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            RoutinesEvent::Open(routine) => self.open_routine(routine, window, cx),
            RoutinesEvent::New => {
                let nobody = SharedString::default;
                let routine =
                    RoutineKey { machine: nobody(), profile: ProfileId::default(), id: RoutineId::default() };
                self.open_routine(&RoutineRef { routine, title: "New routine".into() }, window, cx);
            }
            RoutinesEvent::Gone(key) => {
                let open = self.tiles.read(cx).routines().into_iter().find(|it| it.read(cx).key == *key);
                // What the user wrote there would be lost.
                if let Some(open) = open.filter(|open| !open.read(cx).is_dirty(cx)) {
                    self.tiles.update(cx, |tiles, cx| tiles.remove(&open.into(), window, cx));
                }
            }
            RoutinesEvent::Refresh => self.wake_all(),
        }
    }

    /// Shows a routine, in a new tab if it isn't open.
    pub(super) fn open_routine(&mut self, routine: &RoutineRef, window: &mut Window, cx: &mut Context<Self>) {
        self.wake_all();
        self.close_settings(cx);
        let tab = Tab::Routine(self.routine(routine, window, cx));
        let is_open = self.tiles.read(cx).layout().tabs().any(|it| *it == tab);
        self.tiles.update(cx, |tiles, cx| match is_open {
            true => tiles.show(&tab, window, cx),
            false => tiles.open(tab, window, cx),
        });
    }

    /// The view of a routine, which may be there already.
    pub(super) fn routine(
        &mut self,
        routine: &RoutineRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RoutineView> {
        let is_it = |it: &Entity<RoutineView>| it.read(cx).key == routine.routine;
        if let Some(open) = self.tiles.read(cx).routines().into_iter().find(is_it) {
            return open;
        }
        if let Some(index) = self.unsaved.iter().position(is_it) {
            return self.unsaved.remove(index);
        }
        let routines = self.routines.clone();
        let view = cx.new(|cx| RoutineView::new(routine.clone(), routines, window, cx));
        cx.subscribe_in(&view, window, |this, view, event, window, cx| match event {
            RoutineEvent::Changed => {
                // The tab shows some of it, and is saved with its title.
                this.tiles.update(cx, |_, cx| cx.notify());
                this.save_chats(cx);
            }
            RoutineEvent::Created => {
                // The user may have closed it meanwhile, and then it is only in the list.
                this.unsaved.retain(|it| it != view);
                this.mark_active(cx);
                this.save_chats(cx);
            }
            RoutineEvent::Cancelled => {
                let tab = Tab::Routine(view.clone());
                this.tiles.update(cx, |tiles, cx| tiles.close(&tab, window, cx));
            }
            RoutineEvent::Open(chat) => {
                this.inbox.update(cx, |inbox, _| inbox.read_item(&chat.key));
                this.open(chat, window, cx);
            }
        })
        .detach();
        view
    }

    /// What is being saved goes on without the tile, and what the user wrote is kept.
    pub(super) fn leave_routine(&mut self, routine: &Entity<RoutineView>, cx: &mut Context<Self>) {
        if routine.read(cx).is_dirty(cx) {
            self.unsaved.push(routine.clone());
        }
    }

    pub(super) fn remove_routines_of(
        &mut self,
        machine: &SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.unsaved.retain(|routine| routine.read(cx).key.machine != *machine);
        let open = self.tiles.read(cx).routines().into_iter();
        for routine in open.filter(|it| it.read(cx).key.machine == *machine).collect::<Vec<_>>() {
            self.tiles.update(cx, |tiles, cx| tiles.remove(&routine.into(), window, cx));
        }
    }

    /// Tells the list which routines are open, since it asks only for what the user can see.
    pub(super) fn mark_routines(&self, cx: &mut Context<Self>) {
        let tiles = self.tiles.read(cx);
        let active = tiles.active().and_then(Tab::routine).map(|routine| routine.read(cx).key.clone());
        let open = tiles.routines().iter().map(|routine| routine.read(cx).key.clone()).collect();
        self.routines.update(cx, |routines, cx| routines.set_open(open, active, cx));
    }
}
