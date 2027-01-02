//! The files and folders that open above the message box when the user types an `@`. They are those of the folder
//! where the chat works, on the machine of Hermes, and `complete.path` lists them.
//!
//! It only writes. A file or folder gets into the message as `refs::path_reference` writes it, and Hermes reads it from
//! the text of the message when that goes out. A folder that is taken is a reference already, and what the user
//! types after it goes on inside of it.
//!
//! The other things that Hermes offers after an `@` are left out: a diff, a commit or a web page adds text to the
//! message that the user doesn't see here.

use super::{ChatView, guard::LOOK};
use crate::{
    gateway::is_unknown,
    refs,
    suggest::{self, Place, Suggests, starts_word},
    theme::Theme,
};
use anyhow::Result;
use gpui::{
    Context, Deferred, Div, EntityInputHandler, KeyUpEvent, ScrollHandle, SharedString, Task, Window, div,
    prelude::*, relative, rems,
};
use gpui_kit::component::{Icon, IconName, Sizable};
use serde_json::{Value, json};
use std::{
    ops::Range,
    time::{Duration, Instant},
};

/// How long the user has to stop typing before Hermes is asked.
const PAUSE: Duration = Duration::from_millis(120);
/// How long after the last key Enter and Tab wait for the answer, so that somebody who types `@name` and presses
/// Enter at once doesn't send what they meant to choose.
const PATIENCE: Duration = Duration::from_millis(1500);
/// A folder with no more letters than this stays whole beside a long name. A longer one keeps a third of the row.
const SHORT_FOLDER: usize = 14;

#[derive(Default)]
pub(super) struct FileList {
    open: Option<Open>,
    /// Where the `@` is whose list the user closed. It stays closed for this word.
    closed_at: Option<usize>,
    place: Place,
    /// Hermes is too old to list files.
    is_unsupported: bool,
    /// A card is above the box. The list would cover it, so there is none.
    has_card: bool,
    /// When a card closed the list.
    covered: Option<Instant>,
}

impl FileList {
    /// Closes it, and drops what Hermes is asked for.
    pub fn close(&mut self) {
        self.open = None;
    }

    /// Another connection can have another Hermes.
    pub fn reset(&mut self) {
        (self.open, self.closed_at, self.is_unsupported) = (None, None, false);
    }

    /// Whether a card is above the box, which a list would cover.
    pub fn has_card(&self) -> bool {
        self.has_card
    }

    /// Where the lists open.
    pub fn place(&self) -> &Place {
        &self.place
    }

    /// Follows the cards as they are drawn. One that comes closes the list at once.
    pub fn follow_cards(&mut self, has_card: bool, now: Instant) {
        self.has_card = has_card;
        if has_card && self.open.take().is_some() {
            self.covered = Some(now);
        }
    }

    /// The card closed the list of the commands.
    pub fn covered_commands(&mut self, now: Instant) {
        self.covered = Some(now);
    }

    /// Whether a card closed a list a moment ago, so that Enter and Tab were meant for that.
    fn has_just_closed(&self, now: Instant) -> bool {
        self.covered.is_some_and(|at| now.saturating_duration_since(at) < LOOK)
    }
}

/// The word at the cursor while it may name a file. There is nothing to show until Hermes has answered.
struct Open {
    word: Word,
    /// What was found, and the word that it was for.
    found: Vec<Found>,
    answered: Option<Word>,
    /// When the user changed the word.
    since: Instant,
    /// The path that the user went to. Before that, the first one is chosen.
    chosen: Option<String>,
    scroll: ScrollHandle,
    /// Ends when another question takes its place, so a late answer is never taken.
    asking: Task<()>,
}

#[derive(Clone, Debug, PartialEq)]
struct Word {
    /// Where the `@` is.
    start: usize,
    /// What the user typed of the path.
    path: String,
    /// The user wrote `@folder:`.
    is_folder: bool,
    /// The quote that is open before the cursor.
    quote: Option<char>,
}

impl Word {
    /// The word that Hermes is asked for. After a `@` alone, it only offers kinds of things.
    fn ask(&self) -> String {
        match () {
            // Inside of a folder, files are wanted too.
            _ if self.is_folder && !self.path.contains('/') => format!("@folder:{}", self.path),
            _ if self.path.is_empty() => "@./".to_owned(),
            _ => format!("@{}", self.path),
        }
    }

    /// The folder that the path is in, and what is typed of the name.
    fn parts(&self) -> (&str, &str) {
        self.path.split_at(self.path.rfind('/').map_or(0, |index| index + 1))
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Found {
    /// From the folder of the chat. That of a folder ends with a slash.
    path: String,
    is_folder: bool,
    /// How a message names it.
    reference: String,
}

impl Found {
    /// The name and the folder that it is in.
    fn parts(&self) -> (&str, &str) {
        let end = self.path.strip_suffix('/').unwrap_or(&self.path).rfind('/').map_or(0, |index| index + 1);
        let (folder, name) = self.path.split_at(end);
        (name, folder)
    }
}

/// What is typed after an `@`, if it can be a file or a folder.
fn query(typed: &str) -> Option<(bool, String, Option<char>)> {
    let kinds = [("file:", false), ("folder:", true)];
    let kind = kinds.into_iter().find_map(|(kind, is_folder)| Some((typed.strip_prefix(kind)?, is_folder)));
    let Some((path, is_folder)) = kind else {
        // These are other things for Hermes, such as `@diff` or `@url:`.
        let is_other = typed.contains([':', '`', '"', '\'']) || ["diff", "staged"].contains(&typed);
        return (!is_other && !typed.contains(char::is_whitespace)).then(|| (false, typed.to_owned(), None));
    };
    match path.chars().next().filter(|it| "`\"'".contains(*it)) {
        None => (!path.contains(char::is_whitespace)).then(|| (is_folder, path.to_owned(), None)),
        Some(quote) => match path[1..].split_once(quote) {
            None => Some((is_folder, path[1..].to_owned(), Some(quote))),
            // A folder that was taken: what is typed after it goes on inside of it.
            Some((folder, more)) if folder.ends_with('/') && !more.contains(char::is_whitespace) => {
                Some((is_folder, format!("{folder}{more}"), None))
            }
            Some(_) => None,
        },
    }
}

fn word_at(text: &str, cursor: usize) -> Option<Word> {
    let before = text.get(..cursor)?;
    let line = before.rfind('\n').map_or(0, |index| index + 1);
    // A name can have an `@` itself, and one in quotes can have spaces.
    before[line..].rmatch_indices('@').find_map(|(index, _)| {
        let start = line + index;
        let (is_folder, path, quote) =
            query(&before[start + 1..]).filter(|_| starts_word(&before[..start]))?;
        Some(Word { start, path, is_folder, quote })
    })
}

/// The files and folders in an answer of Hermes. It also offers kinds of things and profiles. A path out of the
/// folder of the chat is one that it refuses in a message.
fn found(answer: &Value) -> Vec<Found> {
    let item = |item: &Value| {
        let text = item["text"].as_str()?;
        let (path, is_folder) = match text.strip_prefix("@folder:") {
            Some(path) => (format!("{}/", path.trim_end_matches('/')), true),
            None => (text.strip_prefix("@file:")?.to_owned(), false),
        };
        let is_outside = path.starts_with(['/', '~']) || path.split('/').any(|part| part == "..");
        let reference = refs::path_reference(is_folder, &path).filter(|_| !is_outside && path != "/")?;
        Some(Found { path, is_folder, reference })
    };
    answer["items"].as_array().into_iter().flatten().filter_map(item).collect()
}

/// Whether the letters are in the name, in this order.
fn has_letters(name: &str, letters: &str) -> bool {
    let mut name = name.chars().flat_map(char::to_lowercase);
    letters.chars().flat_map(char::to_lowercase).all(|letter| name.any(|it| it == letter))
}

/// What to replace, with what, and how far the cursor then goes back.
fn insertion(text: &str, word: &Word, cursor: usize, found: &Found) -> (Range<usize>, String, usize) {
    let rest = &text[cursor..];
    let more = rest.split(char::is_whitespace).next().unwrap_or_default();
    let mut end = cursor;
    if let Some(quote) = word.quote.filter(|quote| rest.starts_with(*quote)) {
        end += quote.len_utf8();
    } else if !more.is_empty() && found.path.ends_with(more) {
        // The cursor was within the name, and the rest of it goes too.
        end += more.len();
    }
    let after = &text[end..];
    if !found.is_folder {
        return (word.start..end + usize::from(after.starts_with(' ')), format!("{} ", found.reference), 0);
    }
    // What comes after it must not become a part of its name.
    let space = if after.starts_with(|it: char| !it.is_whitespace()) { " " } else { "" };
    (word.start..end, format!("{}{space}", found.reference), space.len())
}

impl ChatView {
    /// Whether the text in the box can name files of this chat. An answer is only text for Hermes, a waiting
    /// message can get no new files, and a chat that isn't begun has no folder yet.
    fn can_list_files(&self) -> bool {
        self.is_live()
            && !self.is_closed()
            && !self.key.is_new()
            && !self.is_preparing
            && !self.answer_box.is_open()
            && !self.is_changing_queued()
            && !self.files_at.is_unsupported
            && !self.files_at.has_card
    }

    /// Opens the list if the user typed, and changes or closes it after the text or the cursor changed.
    pub(super) fn look_for_file(&mut self, is_typed: bool, cx: &mut Context<Self>) {
        if !is_typed && self.files_at.open.is_none() && self.files_at.closed_at.is_none() {
            return;
        }
        let composer = self.composer.read(cx);
        // What an input method is about to write isn't final.
        if composer.is_composing() {
            return;
        }
        let is_cursor = composer.selected_range().is_empty() && composer.selections().len() == 1;
        let (text, cursor) = (composer.value(), composer.cursor());
        let word = word_at(&text, cursor).filter(|_| is_cursor && self.can_list_files());
        let list = &mut self.files_at;
        list.closed_at = list.closed_at.filter(|at| word.as_ref().is_some_and(|word| word.start == *at));
        let word = word.filter(|_| list.closed_at.is_none());
        match (&mut list.open, word) {
            (Some(open), Some(word)) if open.word.start == word.start => {
                if open.word == word {
                    return;
                }
                (open.word, open.chosen) = (word, None);
                open.scroll.scroll_to_item(0);
            }
            (open, Some(word)) if is_typed => {
                *open = Some(Open {
                    word,
                    found: Vec::new(),
                    answered: None,
                    since: Instant::now(),
                    chosen: None,
                    scroll: ScrollHandle::new(),
                    asking: Task::ready(()),
                });
            }
            (None, _) => return,
            (open, _) => *open = None,
        }
        self.ask_for_files(cx);
        cx.notify();
    }

    /// Asks once the user stops typing.
    fn ask_for_files(&mut self, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        let Some(word) = self.files_at.open.as_ref().map(|open| open.word.clone()) else { return };
        let params = self.params(json!({"word": word.ask()}));
        let asking = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let answer = gateway.call("complete.path", params).await;
            this.update(cx, |this, cx| this.files_arrived(word, answer, cx)).ok();
        });
        if let Some(open) = &mut self.files_at.open {
            (open.since, open.asking) = (Instant::now(), asking);
        }
    }

    /// An error shows nothing, like an empty answer.
    fn files_arrived(&mut self, word: Word, answer: Result<Value>, cx: &mut Context<Self>) {
        if answer.as_ref().is_err_and(is_unknown) {
            (self.files_at.open, self.files_at.is_unsupported) = (None, true);
        } else if let Some(open) = self.files_at.open.as_mut().filter(|open| open.word == word) {
            open.found = answer.map(|answer| found(&answer)).unwrap_or_default();
            open.answered = Some(word);
        }
        cx.notify();
    }

    /// What can be taken now. There is nothing if the list isn't open. Until the answer for the word is there,
    /// those of the one before stay, as far as they still fit.
    fn files_shown(&self) -> Vec<&Found> {
        let open = self.files_at.open.as_ref().filter(|_| self.can_list_files());
        let Some((open, answered)) = open.and_then(|open| Some((open, open.answered.as_ref()?))) else {
            return Vec::new();
        };
        let ((folder, name), (old_folder, old_name)) = (open.word.parts(), answered.parts());
        if *answered == open.word {
            open.found.iter().collect()
        } else if folder == old_folder
            && name.starts_with(old_name)
            && answered.is_folder == open.word.is_folder
        {
            open.found.iter().filter(|it| has_letters(it.parts().0, name)).collect()
        } else {
            Vec::new()
        }
    }

    /// Whether the answer for what the user just typed is still on its way.
    fn is_waiting_for_files(&self) -> bool {
        let open = self.files_at.open.as_ref().filter(|_| self.can_list_files());
        open.is_some_and(|open| open.answered.as_ref() != Some(&open.word) && open.since.elapsed() < PATIENCE)
    }

    /// The place of the chosen one in the list.
    fn chosen_file(&self, shown: &[&Found]) -> usize {
        let chosen = self.files_at.open.as_ref().and_then(|open| open.chosen.as_ref());
        shown.iter().position(|it| chosen == Some(&it.path)).unwrap_or(0)
    }

    /// Writes the reference. A file closes the list, and a folder goes on into it.
    fn take_file(&mut self, found: &Found, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.files_at.open else { return };
        let composer = self.composer.read(cx);
        let (text, cursor) = (composer.value(), composer.cursor());
        if word_at(&text, cursor).as_ref() != Some(&open.word) {
            return;
        }
        let (range, new, back) = insertion(&text, &open.word, cursor, found);
        let cursor = range.start + new.len() - back;
        if !found.is_folder {
            self.files_at.close();
        }
        self.write_taken(range, new, cursor, window, cx);
    }

    /// Writes what was taken from a list in one step for “Undo”.
    pub(super) fn write_taken(
        &mut self,
        range: Range<usize>,
        new: String,
        cursor: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer.update(cx, |composer, cx| {
            composer.unmark_text(window, cx);
            composer.begin_undo_group();
            composer.set_selected_range(range, cx);
            composer.replace(new, window, cx);
            composer.set_selected_range(cursor..cursor, cx);
            composer.end_undo_group();
        });
        self.focus(window, cx);
        cx.notify();
    }

    /// Gives the message box its two lists and their keys. Only one of them is open.
    pub(super) fn with_lists(
        &self,
        composer: Div,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let commands = self.command_list(theme, window, cx);
        let released = cx.listener(|this, event: &KeyUpEvent, _, _| {
            if event.keystroke.key == "enter" {
                this.commands.enter_released();
            }
        });
        suggest::with_keys(composer, &self.files_at.place, cx)
            .capture_key_up(released)
            .children(self.file_list(theme, cx))
            .children(commands)
    }

    fn file_list(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Deferred> {
        let open = self.files_at.open.as_ref()?;
        let shown = self.files_shown();
        if shown.is_empty() {
            return None;
        }
        let chosen = self.chosen_file(&shown);
        let rows = shown.iter().enumerate().map(|(index, &found)| {
            let (name, folder) = found.parts();
            let icon = if found.is_folder { IconName::Folder } else { IconName::File };
            let icon = Icon::new(icon).small().text_color(theme.muted);
            let icon = div().flex().flex_none().items_center().justify_center().size(rems(1.5)).child(icon);
            let line = div().flex().flex_1().items_center().gap_2().min_w_0();
            // Where there is little space, the name is what matters.
            let name = div().min_w_0().truncate().child(name.to_owned());
            // Two files of the same name are told apart by it, so it never goes altogether.
            let folder = (!folder.is_empty()).then(|| {
                let is_short = folder.chars().count() <= SHORT_FOLDER;
                let folder = div().flex_shrink(1000.).truncate().child(folder.to_owned());
                let folder = match is_short {
                    true => folder.flex_none().max_w(relative(0.5)),
                    false => folder.min_w(relative(1. / 3.)),
                };
                folder.text_xs().text_color(theme.muted)
            });
            let path = found.path.clone();
            let choose = move |this: &mut Self| {
                let Some(open) = this.files_at.open.as_mut() else { return false };
                let is_new = open.chosen.as_ref() != Some(&path);
                if is_new {
                    open.chosen = Some(path.clone());
                }
                is_new
            };
            let id = SharedString::from(format!("file-at-{}", found.path));
            let found = found.clone();
            suggest::row(id, found.path.clone().into(), index == chosen, theme, choose, cx)
                .on_click(cx.listener(move |this, _, window, cx| this.take_file(&found, window, cx)))
                .child(line.child(icon).child(name).children(folder))
        });
        let rows: Vec<_> = rows.collect();
        Some(suggest::list("files-at", rows, &open.scroll, &self.files_at.place, cx))
    }
}

impl Suggests for ChatView {
    /// While the list is open, or about to be, no message goes out by mistake.
    fn take_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_waiting = self.is_waiting_for_files();
        // The keys are for the list of the input method then.
        let is_composing = self.composer.read(cx).is_composing();
        // The message is only half typed, and the card takes no key that was meant for something else.
        if self.files_at.has_just_closed(Instant::now()) && !is_composing {
            return cx.stop_propagation();
        }
        if self.commands.keeps_enter(Instant::now()) && !is_composing {
            return cx.stop_propagation();
        }
        if self.take_choice(true, window, cx) {
            return cx.stop_propagation();
        }
        let shown = self.files_shown();
        if shown.is_empty() && (!is_waiting || is_composing) {
            return;
        }
        let found = shown.get(self.chosen_file(&shown)).map(|&found| found.clone());
        cx.stop_propagation();
        // What was found for a shorter word may not be what the user means.
        if let Some(found) = found.filter(|_| !is_waiting && !is_composing) {
            self.take_file(&found, window, cx);
        }
    }

    /// What is written already, Enter runs, and Tab only makes ready for what comes after it.
    fn complete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.take_choice(false, window, cx) {
            return cx.stop_propagation();
        }
        self.take_chosen(window, cx);
    }

    fn step(&mut self, is_down: bool, cx: &mut Context<Self>) {
        if self.step_choice(is_down, cx) {
            return cx.stop_propagation();
        }
        let shown = self.files_shown();
        if shown.is_empty() {
            return;
        }
        cx.stop_propagation();
        if self.composer.read(cx).is_composing() {
            return;
        }
        let index = suggest::around(self.chosen_file(&shown), is_down, shown.len());
        let path = shown[index].path.clone();
        if let Some(open) = &mut self.files_at.open {
            open.scroll.scroll_to_item(index);
            open.chosen = Some(path);
        }
        cx.notify();
    }

    fn escape(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.close_choices(cx) {
            return cx.stop_propagation();
        }
        if self.files_shown().is_empty() || self.composer.read(cx).is_composing() {
            return;
        }
        cx.stop_propagation();
        self.files_at.closed_at = self.files_at.open.as_ref().map(|open| open.word.start);
        self.files_at.close();
        cx.notify();
    }

    fn leave(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.close_choices(cx);
        self.files_at.close();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::{self, with_cursor};
    use proptest::{prelude::*, sample::select};

    /// The word where the line is.
    fn at(text: &str) -> (String, usize, Option<Word>) {
        let cursor = text.find('|').unwrap();
        let text = text.replace('|', "");
        let word = word_at(&text, cursor);
        (text, cursor, word)
    }

    fn asked(text: &str) -> Option<(usize, String)> {
        at(text).2.map(|word| (word.start, word.ask()))
    }

    #[test]
    fn finds_the_word_that_names_a_file() {
        let found = |start: usize, ask: &str| Some((start, ask.to_owned()));
        assert_eq!(asked("@|"), found(0, "@./"));
        assert_eq!(asked("Read @ma|in.rs"), found(5, "@ma"));
        assert_eq!(asked("é (@src/|"), found(4, "@src/"));
        assert_eq!(asked("@src/@types|"), found(0, "@src/@types"));
        assert_eq!(asked("@file:|"), found(0, "@./"));
        assert_eq!(asked("@file:ma|"), found(0, "@ma"));
        assert_eq!(asked("@folder:|"), found(0, "@folder:"));
        assert_eq!(asked("@folder:sr|"), found(0, "@folder:sr"));
        assert_eq!(asked("@folder:src/|"), found(0, "@src/"), "files are wanted inside of it");
        assert_eq!(asked("x @folder:`my dir/`|"), found(2, "@my dir/"));
        assert_eq!(asked("x @folder:`my dir/`no|"), found(2, "@my dir/no"));
        assert_eq!(asked("x @file:`my fi|"), found(2, "@my fi"));
        for text in [
            "a@b.c|",
            "a@|",
            "|@src",
            "@src |",
            "@a\n|",
            "@diff|",
            "@staged|",
            "@git:2|",
            "@url:https://a.b|",
            "@file:`a b.txt`|",
            "@file:`a b.txt` and|",
            "@folder:`my dir/` x|",
            "@folder:src/ x|",
        ] {
            assert_eq!(asked(text), None, "{text}");
        }
    }

    #[test]
    fn takes_only_files_and_folders_of_the_chat() {
        let items = [
            "@diff",
            "@file:",
            "@url:",
            "@hermes",
            "@notes:one",
            "@folder:src/",
            "@file:src/a b.rs",
            "@file:../secret",
            "@folder:../",
            "@file:/etc/passwd",
            "@file:`\"'",
        ];
        let answer = json!({"items": items.map(|text| json!({"text": text}))});
        let found = found(&answer);
        let paths: Vec<_> = found.iter().map(|it| (it.reference.as_str(), it.parts())).collect();
        assert_eq!(paths, [("@folder:src/", ("src/", "")), ("@file:`src/a b.rs`", ("a b.rs", "src/"))]);
        assert!(has_letters("MainView.rs", "mv") && !has_letters("main.rs", "nm"));
    }

    #[test]
    fn a_card_closes_the_list_and_holds_enter_for_a_moment() {
        let open = || Open {
            word: word_at("@ma", 3).unwrap(),
            found: Vec::new(),
            answered: None,
            since: Instant::now(),
            chosen: None,
            scroll: ScrollHandle::new(),
            asking: Task::ready(()),
        };
        let now = Instant::now();
        let mut list = FileList::default();
        list.follow_cards(true, now);
        assert!(!list.has_just_closed(now), "there was no list, so Enter sends as always");
        list.follow_cards(false, now);
        list.open = Some(open());
        list.follow_cards(false, now);
        assert!(list.open.is_some() && !list.has_just_closed(now));
        list.follow_cards(true, now);
        assert!(list.open.is_none() && list.has_card && list.has_just_closed(now));
        // More frames don't make it last longer.
        let later = now + LOOK;
        list.follow_cards(true, later);
        assert!(!list.has_just_closed(later));
        // Also if the card is gone at once.
        list.follow_cards(false, now);
        assert!(!list.has_card && list.has_just_closed(now) && !list.has_just_closed(later));
    }

    #[test]
    fn puts_the_reference_in() {
        let put = |text: &str, path: &str| {
            let (mut text, cursor, word) = at(text);
            let is_folder = path.ends_with('/');
            let reference = refs::path_reference(is_folder, path).unwrap();
            let found = Found { path: path.to_owned(), is_folder, reference };
            let (range, new, back) = insertion(&text, &word.unwrap(), cursor, &found);
            let cursor = range.start + new.len() - back;
            text.replace_range(range, &new);
            text.insert(cursor, '|');
            text
        };
        assert_eq!(put("@|", "a.rs"), "@file:a.rs |");
        assert_eq!(put("See @ma| now", "src/main.rs"), "See @file:src/main.rs |now");
        assert_eq!(put("@sr|c/main.rs now", "src/main.rs"), "@file:src/main.rs |now");
        assert_eq!(put("@ma|now", "main.rs"), "@file:main.rs |now", "the word after it stays");
        assert_eq!(put("é @s|", "src/"), "é @folder:src/|");
        assert_eq!(put("@s|now", "src/"), "@folder:src/| now");
        assert_eq!(put("@folder:src/ma|", "src/main.rs"), "@file:src/main.rs |");
        assert_eq!(put("@my|", "my dir/"), "@folder:`my dir/`|");
        assert_eq!(put("@folder:`my dir/`n|", "my dir/n.txt"), "@file:`my dir/n.txt` |");
        assert_eq!(put("@file:`my d|` now", "my dir/n.txt"), "@file:`my dir/n.txt` |now");
    }

    proptest! {
        #[test]
        fn a_reference_takes_only_the_word_at_the_cursor(
            (text, cursor) in with_cursor(random::text(&["@", "@file:", "@folder:", "@folder:`my dir/`", "src/", "main.rs"])),
            path in select(&["a.rs", "src/main.rs", "my dir/é.txt", "src/", "it's/"]),
        ) {
            let Some(word) = word_at(&text, cursor) else { return Ok(()) };
            _ = (word.ask(), word.parts());
            let is_folder = path.ends_with('/');
            let reference = refs::path_reference(is_folder, path).unwrap();
            let found = Found { path: path.to_owned(), is_folder, reference };
            let (range, new, back) = insertion(&text, &word, cursor, &found);
            prop_assert!(range.start == word.start && text[range.start..].starts_with('@') && back <= new.len());
            // More of the text goes only if it is the rest of this name, or a space or a quote that is there again.
            let more = text[cursor..range.end].trim_end_matches(' ');
            prop_assert!(path.ends_with(more) || word.quote.is_some_and(|quote| more == quote.to_string()), "{more:?}");
            let result = format!("{}{new}{}", &text[..range.start], &text[range.end..]);
            prop_assert!(refs::names_files(&result));
        }
    }
}
