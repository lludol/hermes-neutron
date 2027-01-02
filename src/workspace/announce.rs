//! Tells the desktop about new results of routines.

use super::{Section, Workspace, tag};
use crate::{
    chat::{ChatKey, ChatRef},
    inbox::{
        announce::{self, News, Waiting},
        mail::Item,
    },
    preferences::Preferences,
    routines::RoutineKey,
    routines::job::Outcome,
    tiles::Tab,
};
use gpui::{Context, SharedString, Window};
use std::{collections::VecDeque, time::Duration};

/// Results that come within this are one notification.
const SETTLE: Duration = Duration::from_secs(2);

/// Names the notification of several results, and starts the names of the others.
const SUMMARY: &str = "inbox";

/// How many notifications can still be clicked. The desktop hardly keeps more.
const MAX_SHOWN: usize = 100;

#[derive(Default)]
pub(super) struct Announcer {
    waiting: Waiting,
    /// The results of the last notifications that were shown, for a click on one of them.
    shown: VecDeque<(SharedString, ChatRef)>,
}

impl Announcer {
    fn remember(&mut self, tag: SharedString, chat: ChatRef) {
        self.shown.retain(|(it, _)| *it != tag);
        self.shown.push_back((tag, chat));
        if self.shown.len() > MAX_SHOWN {
            self.shown.pop_front();
        }
    }

    fn result(&self, tag: &SharedString) -> Option<ChatRef> {
        self.shown.iter().find(|(it, _)| it == tag).map(|(_, chat)| chat.clone())
    }
}

impl Workspace {
    pub(super) fn announce(&mut self, new: Vec<Item>, window: &mut Window, cx: &mut Context<Self>) {
        let mut waiting = std::mem::take(&mut self.announcer.waiting);
        let must_wait = waiting.add(new, |key| self.is_result_seen(key, window, cx));
        self.announcer.waiting = waiting;
        if !must_wait {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(SETTLE).await;
                // After a lost connection, the profiles answer one after another.
                let is_loading = this.read_with(cx, |this, cx| this.inbox.read(cx).is_loading());
                if !matches!(is_loading, Ok(true)) {
                    break;
                }
            }
            this.update_in(cx, Self::announce_now).ok();
        })
        .detach();
    }

    fn announce_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_on = Preferences::of(cx).notifies;
        let mut waiting = std::mem::take(&mut self.announcer.waiting);
        let news = waiting.take(is_on, |item| self.is_news(item, window, cx));
        self.announcer.waiting = waiting;
        match news {
            Some(News::One(item)) => self.announce_one(item, window, cx),
            Some(News::Many(items)) => {
                let (title, text) = announce::many(&items, Preferences::of(cx).notifies_text);
                self.notify(SUMMARY.into(), title.into(), &text, cx);
            }
            None => {}
        }
    }

    /// The list of the inbox says only since Hermes 1.1.3 whether a run failed, so the runs of the routine are asked for.
    fn announce_one(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        let routine = RoutineKey {
            id: item.job.clone(),
            machine: item.key.machine.clone(),
            profile: item.key.profile.clone(),
        };
        let runs = self.routines.update(cx, |routines, cx| routines.runs(&routine, 5, cx));
        cx.spawn_in(window, async move |this, cx| {
            // Without an answer, the notification says only what the result says.
            let has_failed = item.has_failed
                || runs.await.is_ok_and(|runs| {
                    runs.iter().any(|run| run.id == item.key.id && run.outcome == Some(Outcome::Failed))
                });
            this.update_in(cx, |this, window, cx| {
                let preferences = Preferences::of(cx);
                // It may have been read or opened meanwhile.
                if !preferences.notifies || !this.is_news(&item, window, cx) {
                    return;
                }
                let machine = this.host(&item.key.machine).filter(|_| this.sidebar.read(cx).has_machines());
                let origin = machine.map(|host| format!("{} · {}", host.machine.name, item.key.profile));
                let (title, text) =
                    announce::one(&item, origin.as_deref(), preferences.notifies_text, has_failed);
                // Not that of the chat, which has its own notifications if the user goes on with it.
                let tag: SharedString = format!("{SUMMARY}/{}", tag(item.key.parts())).into();
                this.announcer.remember(tag.clone(), item.chat());
                this.notify(tag, title.into(), &text, cx);
            })
            .ok();
        })
        .detach();
    }

    fn is_news(&self, item: &Item, window: &Window, cx: &Context<Self>) -> bool {
        self.inbox.read(cx).is_unread(&item.key) && !self.is_result_seen(&item.key, window, cx)
    }

    /// Whether the window is in use, with the inbox or the result in view.
    fn is_result_seen(&self, key: &ChatKey, window: &Window, cx: &Context<Self>) -> bool {
        let is_in_front = window.is_window_active() && !self.is_covered(cx);
        is_in_front
            && (self.section == Section::Inbox
                || self
                    .tiles
                    .read(cx)
                    .in_view()
                    .iter()
                    .filter_map(Tab::chat)
                    .any(|chat| chat.read(cx).key == *key))
    }

    /// Shows the result whose notification the user clicked, or the inbox for one of several. Returns whether it
    /// was such a notification.
    pub(super) fn show_announced(
        &mut self,
        notified: &SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let chat = self.announcer.result(notified);
        if chat.is_none() && notified != SUMMARY {
            return false;
        }
        self.show_section(Section::Inbox, cx);
        if let Some(chat) = chat {
            self.inbox.update(cx, |inbox, _| inbox.read_item(&chat.key));
            self.open(&chat, window, cx);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_notifications_are_remembered() {
        let mut announcer = Announcer::default();
        let chat = |id: usize| {
            let key = ChatKey {
                machine: "m".into(),
                profile: "p".into(),
                id: crate::ids::ChatId::new(id.to_string()),
            };
            ChatRef { key, title: "A".into() }
        };
        let tag = |id: usize| SharedString::from(id.to_string());
        (0..MAX_SHOWN).for_each(|id| announcer.remember(tag(id), chat(id)));
        // It comes once more, so it is the last one now.
        announcer.remember(tag(0), chat(0));
        announcer.remember(tag(MAX_SHOWN), chat(MAX_SHOWN));
        assert_eq!(announcer.shown.len(), MAX_SHOWN);
        assert_eq!(
            [0, 1, 2, MAX_SHOWN].map(|id| announcer.result(&tag(id)).is_some()),
            [true, false, true, true]
        );
    }
}
