//! The page of the usage, which is in the place of the list and the tiles, and which machines and profiles it asks.

use super::Workspace;
use crate::usage::{Source, Usage, UsageEvent};
use gpui::{Context, Entity, Window};

impl Workspace {
    pub(super) fn usage_event(
        &mut self,
        _: &Entity<Usage>,
        event: &UsageEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            UsageEvent::Refresh => self.wake_all(),
            UsageEvent::Closed => self.leave_page(window, cx, |this, cx| this.show_usage(false, cx)),
        }
    }

    pub(super) fn show_usage(&mut self, is_shown: bool, cx: &mut Context<Self>) {
        if self.is_in_usage == is_shown {
            return;
        }
        self.is_in_usage = is_shown;
        if is_shown {
            self.settings = None;
            self.show_kanban(false, cx);
        }
        self.usage.update(cx, |usage, cx| usage.set_in_view(is_shown, cx));
        self.update_list(cx);
        cx.notify();
    }

    /// Tells the page about all machines, also those without a connection, whose numbers are missing.
    pub(super) fn update_usage(&self, cx: &mut Context<Self>) {
        let sidebar = self.sidebar.read(cx);
        let shown = sidebar.choices();
        let sources = self.hosts.iter().map(|host| {
            let id = &host.machine.id;
            let profiles =
                shown.iter().find(|(machine, ..)| machine == id).map(|(.., profiles)| profiles.clone());
            Source {
                id: id.clone(),
                name: host.machine.name.clone(),
                gateway: host.connection.as_ref().map(|(gateway, _)| gateway.clone()),
                session: host.connection.as_ref().map(|(_, session)| session.clone()),
                profiles: profiles.unwrap_or_default(),
                is_listed: sidebar.is_listed(id),
            }
        });
        let (sources, hides_profiles) = (sources.collect(), sidebar.hides_profiles());
        self.usage.update(cx, |usage, cx| usage.set_sources(sources, hides_profiles, cx));
    }
}
