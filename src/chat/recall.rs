//! Up in an empty message box brings back what was typed before, as in a shell. It never sends.

use super::ChatView;
use crate::{
    history::{Entries, History},
    ids::ProfileId,
};
use gpui::{Context, Div, Focusable, SharedString, Window, prelude::*};
use gpui_kit::component::input::{MoveDown, MoveToEnd, MoveUp};
use std::time::{Duration, Instant};

/// How long after Up a message still comes, if the list wasn't here yet.
const PATIENCE: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct Recall {
    walk: Option<Walk>,
    /// Since when the user waits for the list.
    wanted: Option<Instant>,
}

/// Where the user is among the earlier messages.
struct Walk {
    /// The list as it was at the first Up, so that a new one doesn't move the user.
    entries: Entries,
    at: usize,
    /// What the box has. Once the user changes it, it is a draft like any other.
    shown: SharedString,
}

impl Recall {
    /// Whether the box has a message that was brought back, unchanged.
    pub fn shows(&self, text: &str) -> bool {
        self.walk.as_ref().is_some_and(|it| it.shown == text)
    }
}

#[derive(Debug, PartialEq)]
enum Step {
    /// The key moves the cursor, as always.
    Pass,
    /// There is no earlier message.
    Stay,
    /// The box shows the message at this place in the list.
    Show(usize),
    Empty,
}

/// What Up (`is_older`) or Down does. `walk` has the text that was brought back, its place and how long the list
/// is. It goes on while the box has that text with the cursor at its end. Whoever moves the cursor elsewhere is
/// working on the text, also if it has several lines.
fn step(
    walk: Option<(&str, usize, usize)>,
    text: &str,
    is_at_end: bool,
    is_older: bool,
    count: usize,
) -> Step {
    match walk.filter(|(shown, ..)| *shown == text && is_at_end) {
        Some((_, at, count)) if is_older && at + 1 < count => Step::Show(at + 1),
        Some(_) if is_older => Step::Stay,
        Some((_, 0, _)) => Step::Empty,
        Some((_, at, _)) => Step::Show(at - 1),
        None if is_older && text.is_empty() && count > 0 => Step::Show(0),
        None => Step::Pass,
    }
}

impl ChatView {
    /// Whether the box is for a new message.
    fn can_recall(&self) -> bool {
        !self.answer_box.is_open() && self.editing.is_none() && !self.is_preparing
    }

    /// Reads the list ahead, so that Up doesn't wait.
    pub(super) fn load_history(&self, cx: &mut Context<Self>) {
        if let Some(gateway) = &self.gateway {
            History::load(gateway, self.history_key(), cx);
        }
    }

    fn history_key(&self) -> (SharedString, ProfileId) {
        (self.key.machine.clone(), self.key.profile.clone())
    }

    /// Returns whether the key was for this.
    fn recall(&mut self, is_older: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let composer = self.composer.read(cx);
        // The keys are for the list of the input method then.
        let Some(gateway) = self.gateway.clone().filter(|_| !composer.is_composing()) else { return false };
        if !self.can_recall() {
            return false;
        }
        let text = composer.value();
        let is_at_end = composer.selected_range() == (text.len()..text.len());
        if is_older {
            self.load_history(cx);
        }
        let key = self.history_key();
        let entries = History::of(&gateway, &key, cx);
        let walk = self.recall.walk.as_ref().map(|it| (it.shown.as_ref(), it.at, it.entries.len()));
        let count = entries.as_ref().map_or(0, |it| it.len());
        match step(walk, &text, is_at_end, is_older, count) {
            Step::Pass => {
                if is_older && text.is_empty() && entries.is_none() && History::is_reading(&key, cx) {
                    self.recall.wanted = Some(Instant::now());
                }
                return false;
            }
            Step::Stay => {}
            Step::Show(at) => {
                // A first Up takes the newest list, and the walk keeps it.
                let walk = self.recall.walk.take().filter(|it| it.shown == text);
                if let Some(entries) = walk.map(|it| it.entries).or(entries) {
                    self.show_earlier(entries, at, window, cx);
                }
            }
            Step::Empty => {
                self.recall.walk = None;
                self.put_into_box("", window, cx);
            }
        }
        true
    }

    fn show_earlier(&mut self, entries: Entries, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = entries.get(at).cloned() else { return };
        self.put_into_box(&entry, window, cx);
        // The box may write line ends in its own way.
        let shown = self.composer.read(cx).value();
        self.recall.walk = Some(Walk { entries, at, shown });
    }

    /// Writes into the box, with the cursor at the end. “Undo” brings back what was there.
    fn put_into_box(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.composer.update(cx, |composer, cx| {
            composer.replace_all(text, window, cx);
            let end = composer.value().len();
            composer.set_selected_range(end..end, cx);
        });
        // A message that is higher than the box is scrolled to its end by this only, once the box has laid it out.
        window.on_next_frame(|window, _| {
            window.on_next_frame(|window, cx| window.dispatch_action(Box::new(MoveToEnd), cx));
        });
        cx.notify();
    }

    /// The list that the user waits for may be here.
    pub(super) fn recall_arrived(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(since) = self.recall.wanted else { return };
        if History::is_reading(&self.history_key(), cx) {
            return;
        }
        self.recall.wanted = None;
        let composer = self.composer.read(cx);
        let is_there = composer.focus_handle(cx).is_focused(window)
            && composer.value().is_empty()
            && !composer.is_composing();
        if is_there && since.elapsed() < PATIENCE && self.can_recall() {
            self.recall(true, window, cx);
        }
    }

    /// The user typed, or left the box.
    pub(super) fn stop_waiting_for_history(&mut self) {
        self.recall.wanted = None;
    }

    /// Gives the message box its keys. An open list has its own, and is no part of `text`.
    pub(super) fn with_recall(&self, text: Div, cx: &mut Context<Self>) -> Div {
        text.capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
            if this.recall(true, window, cx) {
                cx.stop_propagation();
            }
        }))
        .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
            if this.recall(false, window, cx) {
                cx.stop_propagation();
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_back_and_forth() {
        assert_eq!(step(None, "", true, true, 3), Step::Show(0));
        assert_eq!(step(Some(("c", 0, 3)), "c", true, true, 3), Step::Show(1));
        assert_eq!(step(Some(("a", 2, 3)), "a", true, true, 3), Step::Stay);
        assert_eq!(step(Some(("a", 2, 3)), "a", true, false, 3), Step::Show(1));
        assert_eq!(step(Some(("c", 0, 3)), "c", true, false, 3), Step::Empty);
        assert_eq!(step(None, "", true, false, 3), Step::Pass, "Down alone brings nothing");
        assert_eq!(step(None, "", true, true, 0), Step::Pass);
    }

    #[test]
    fn a_draft_is_never_replaced() {
        assert_eq!(step(None, "a draft", true, true, 3), Step::Pass);
        assert_eq!(step(None, " ", true, true, 3), Step::Pass);
        // Changed, or the cursor is inside of it.
        assert_eq!(step(Some(("c", 0, 3)), "cc", true, true, 3), Step::Pass);
        assert_eq!(step(Some(("c", 0, 3)), "cc", true, false, 3), Step::Pass);
        assert_eq!(step(Some(("one\ntwo", 1, 3)), "one\ntwo", false, true, 3), Step::Pass);
        assert_eq!(step(Some(("one\ntwo", 1, 3)), "one\ntwo", false, false, 3), Step::Pass);
        // Deleted by the user, so Up starts with the newest again.
        assert_eq!(step(Some(("b", 1, 3)), "", true, true, 3), Step::Show(0));
    }
}
