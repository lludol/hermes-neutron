//! Which machines and profiles are asked about the sign-ins of their providers.

use super::Workspace;
use crate::sign_ins::{SignIns, Source};
use gpui::Context;

impl Workspace {
    /// Tells it about all machines, also those without a connection, whose notices stay.
    pub(super) fn update_sign_ins(&self, cx: &mut Context<Self>) {
        let shown = self.sidebar.read(cx).choices();
        let sources = self.hosts.iter().map(|host| {
            let id = &host.machine.id;
            let profiles = shown.iter().find(|(machine, ..)| machine == id).map(|(.., profiles)| profiles);
            Source {
                id: id.clone(),
                name: host.machine.name.clone(),
                gateway: host.connection.as_ref().map(|(gateway, _)| gateway.clone()),
                session: host.connection.as_ref().map(|(_, session)| session.clone()),
                profiles: profiles.cloned().unwrap_or_default(),
            }
        });
        let sources = sources.collect();
        SignIns::of(cx).update(cx, |sign_ins, cx| sign_ins.set_sources(sources, cx));
    }
}
