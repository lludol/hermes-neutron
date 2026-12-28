//! Opens the connections, and replaces one that still works by a new one. Hermes can stop sending the events of one chat
//! over a connection, and nothing but another connection brings them back.

use super::{ASK_DELAY, Workspace, offer_computer};
use crate::{
    api::Session,
    chat::resend::{Resend, Resends, Stage},
    gateway::{self, Gateway},
    preferences::Preferences,
    transcript::Event,
};
use anyhow::Result;
use async_channel::Receiver;
use gpui::{AppContext, AsyncApp, Context, SharedString, Task, WeakEntity};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// A machine gets no more than one new connection for this in this time, whatever its Hermes says.
const LEAST_TIME: Duration = Duration::from_secs(600);

/// A connection that no chat uses yet.
pub(super) struct Line {
    pub gateway: Arc<Gateway>,
    pub events: Receiver<Event>,
}

/// The change of the connection of one machine.
#[derive(Default)]
pub(super) struct Renewal {
    /// When the last one was tried or done.
    last: Option<Instant>,
    /// One waits for its moment.
    is_due: bool,
    task: Option<Task<()>>,
    /// The connection that takes the place of the one that was just closed.
    pub next: Option<Line>,
}

impl Renewal {
    /// Whether a chat that has missed something gets a new connection.
    fn begins(&mut self, now: Instant) -> bool {
        let is_early = self.last.is_some_and(|last| now.duration_since(last) < LEAST_TIME);
        let begins = !self.is_due && !is_early;
        self.is_due |= begins;
        begins
    }

    /// Counts from now on, also if nothing comes of it.
    fn tries(&mut self, now: Instant) {
        self.last = Some(now);
    }

    /// The connection has ended, or the new one didn't come.
    pub fn stop(&mut self) {
        self.is_due = false;
        self.task = None;
    }

    /// What stays if the user changes the machine.
    pub fn of_next_host(&self) -> Self {
        Self { last: self.last, ..Self::default() }
    }
}

/// Connects to a machine, and tells Hermes what the app can do.
pub(super) async fn open(session: &Session, cx: &mut AsyncApp) -> Result<Line> {
    let login = session.clone();
    let url = cx.background_spawn(async move { login.run(|client| client.socket_url()) }).await?;
    let connecting = cx.background_spawn(async move { gateway::connect(&url).await });
    let (gateway, events, driver) = connecting.await?;
    cx.background_spawn(driver).detach();
    // Questions come as events then. Passwords are asked for in requests in any case.
    let answer = gateway.call("client.capabilities", json!({"server_requests": false})).await?;
    if answer["device_bridge"] == Value::Bool(true) {
        gateway.change_offer();
    }
    // Hermes tells a chat about the computer when the chat is opened, so this comes before.
    offer_computer(&gateway, cx).await;
    Ok(Line { gateway, events })
}

/// Does something at the first moment when nothing is on its way over the connection of a machine.
async fn when_free(
    this: &WeakEntity<Workspace>,
    id: &SharedString,
    cx: &mut AsyncApp,
    act: impl FnOnce(&mut Workspace, &mut Context<Workspace>),
) -> Result<()> {
    while this.update(cx, |this, cx| this.needs_connection(id, cx))? {
        cx.background_executor().timer(ASK_DELAY).await;
    }
    this.update(cx, act)
}

impl Workspace {
    /// Gives a machine a new connection, once nothing is on its way over the one that it has. The new one is made while
    /// the old one is still in use. So the machine is never offline, and keeps the old one if there is no other.
    pub(super) fn renew(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.iter_mut().find(|host| host.machine.id == *id) else { return };
        let Some((_, session)) = host.connection.clone() else { return };
        if !host.renewal.begins(Instant::now()) {
            return;
        }
        let id = id.clone();
        host.renewal.task = Some(cx.spawn(async move |this, cx| {
            let tries =
                |this: &mut Self, _: &mut Context<Self>| this.renewal(&id, |it| it.tries(Instant::now()));
            if when_free(&this, &id, cx, tries).await.is_err() {
                return;
            }
            let offers_computer = cx.update(|cx| Preferences::of(cx).offers_computer);
            match open(&session, cx).await {
                Ok(line) => {
                    let switch =
                        |this: &mut Self, cx: &mut Context<Self>| this.switch(&id, line, offers_computer, cx);
                    when_free(&this, &id, cx, switch).await.ok();
                }
                Err(_) => _ = this.update(cx, |this, _| this.renewal(&id, |it| it.is_due = false)),
            }
        }));
    }

    fn renewal(&mut self, id: &SharedString, change: impl FnOnce(&mut Renewal)) {
        if let Some(host) = self.hosts.iter_mut().find(|host| host.machine.id == *id) {
            change(&mut host.renewal);
        }
    }

    /// Whether something would be lost or fail if the connection of a machine ended now.
    fn needs_connection(&self, id: &SharedString, cx: &Context<Self>) -> bool {
        let Some((gateway, _)) = self.host(id).and_then(|host| host.connection.as_ref()) else { return true };
        let is_sent_again = |it: &Resend| it.chat.machine == *id && it.stage == Stage::Going;
        !gateway.is_quiet()
            || self.chats_of(id, cx).iter().any(|chat| chat.read(cx).needs_connection())
            || Resends::all(cx).iter().any(is_sent_again)
            // A group can have agents of several machines.
            || self.groups.read(cx).is_busy()
            || self.tiles.read(cx).rooms().iter().any(|room| room.read(cx).is_seating())
            || self.inbox.read(cx).is_working()
    }

    /// Ends the connection, and `Connection::keep` goes on with the new one at once.
    fn switch(&mut self, id: &SharedString, line: Line, offers_computer: bool, cx: &mut Context<Self>) {
        self.renewal(id, |it| {
            it.tries(Instant::now());
            it.is_due = false;
        });
        // A choice of the user is only told to the connection in use.
        if line.gateway.is_closed() || Preferences::of(cx).offers_computer != offers_computer {
            return;
        }
        let Some((old, _)) = self.host(id).and_then(|host| host.connection.clone()) else { return };
        for chat in self.chats_to_follow(id, cx) {
            chat.update(cx, |chat, _| chat.goes_on());
        }
        self.renewal(id, |it| it.next = Some(line));
        old.close();
    }

    pub(super) fn take_next(&mut self, id: &SharedString) -> Option<Line> {
        self.hosts.iter_mut().find(|host| host.machine.id == *id)?.renewal.next.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Says after how many seconds a machine gets a new connection, if a chat has missed something every `pause`
    /// seconds, and it always takes `wait` seconds until nothing is on its way.
    fn renewals(renewal: &mut Renewal, pause: u64, wait: u64, end: u64) -> Vec<u64> {
        let start = Instant::now();
        let mut done = Vec::new();
        let mut free_at = None;
        for time in 0..end {
            let now = start + Duration::from_secs(time);
            if time % pause == 0 && renewal.begins(now) {
                free_at = Some(time + wait);
            }
            if free_at == Some(time) {
                renewal.tries(now);
                renewal.is_due = false;
                done.push(time);
            }
        }
        done
    }

    #[test]
    fn a_machine_gets_one_new_connection_in_ten_minutes() {
        assert_eq!(renewals(&mut Renewal::default(), 40, 0, 599), [0]);
        assert_eq!(renewals(&mut Renewal::default(), 40, 0, 1300), [0, 600, 1200]);
        // It counts from when the connection was changed, and not from when the chat was found.
        assert_eq!(renewals(&mut Renewal::default(), 40, 550, 1709), [550]);
    }

    #[test]
    fn a_lost_connection_or_another_address_changes_nothing_about_that() {
        let mut renewal = Renewal::default();
        let start = Instant::now();
        let at = |time| start + Duration::from_secs(time);
        assert!(renewal.begins(at(0)) && !renewal.begins(at(4)));
        // The connection ends by itself before its moment comes, so there was none for this.
        renewal.stop();
        assert!(renewal.begins(at(8)));
        renewal.tries(at(9));
        renewal.stop();
        assert!(!renewal.begins(at(50)) && !renewal.of_next_host().begins(at(608)));
        assert!(renewal.of_next_host().begins(at(609)));
    }
}
