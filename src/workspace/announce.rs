//! Tells the desktop about new results of routines.

use super::{Section, Workspace, tag};
use crate::{
    chat::{ChatKey, ChatRef},
    inbox::{
        announce::{self, News, Waiting},
        mail::Item,
    },
    preferences::Preferences,
    routines::job::Outcome,
    tiles::Tab,
};
use gpui::{Context, SharedString, Window};
use std::{collections::HashMap, time::Duration};

/// Results that come within this are one notification.
const SETTLE: Duration = Duration::from_secs(2);

/// Names the notification of several results, and starts the names of the others.
const SUMMARY: &str = "inbox";

#[derive(Default)]
pub(super) struct Announcer {
    waiting: Waiting,
    /// The result of each notification that was shown, for a click on it.
    shown: HashMap<SharedString, ChatRef>,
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

    /// The list of the inbox doesn't say whether a run failed, so the runs of the routine are asked for.
    fn announce_one(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        let routine = ChatKey { id: item.job.clone(), ..item.key.clone() };
        let runs = self.routines.update(cx, |routines, cx| routines.runs(&routine, 5, cx));
        cx.spawn_in(window, async move |this, cx| {
            // Without an answer, the notification says only what the result says.
            let has_failed = runs.await.is_ok_and(|runs| {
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
                let tag: SharedString = format!("{SUMMARY}/{}", tag(&item.key)).into();
                this.announcer.shown.insert(tag.clone(), item.chat());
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
        let is_in_front = window.is_window_active() && self.settings.is_none();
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
        let chat = self.announcer.shown.get(notified).cloned();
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
