//! The tab with the usage: what it wants from the rest of the app, and which machines and profiles it asks.

use super::Workspace;
use crate::{
    tiles::PageKind,
    usage::{Source, Usage, UsageEvent},
};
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
            UsageEvent::Full => self.toggle_full(PageKind::Usage, window, cx),
        }
    }

    /// Tells it about all machines, also those without a connection, whose numbers are missing.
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
