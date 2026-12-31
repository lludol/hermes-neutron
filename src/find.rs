//! Finds words in the open chat or group. The older messages are read as long as the search is open, so that it
//! covers all of them in the end.

use crate::{
    chat::{Reply, ReplyPart, column},
    theme::{BAR_HEIGHT, Theme, loader, title_tooltip},
};
use gpui::{
    App, Context, Div, Entity, HighlightStyle, Hsla, ListOffset, Pixels, SharedString, Task, Window, div,
    prelude::*, px,
};
use gpui_kit::{
    base::RangeHighlight,
    component::{
        Disableable, Icon, IconName, Sizable,
        button::{Button, ButtonVariants},
        input::{Escape, Input, InputEvent, InputState},
    },
};
use std::{
    collections::HashMap,
    ops::Range,
    time::{Duration, Instant},
};

/// How long the search works before the window may draw a frame.
const STEP: Duration = Duration::from_millis(3);

/// Changes at nearly the same time, such as keys or parts of a reply, are searched once.
const DELAY: Duration = Duration::from_millis(100);

pub struct Finder {
    input: Entity<InputState>,
    query: String,
    /// What was found in each entry that was searched, by the entry's key.
    found: HashMap<u64, Found>,
    /// All of it, from the first message to the last one.
    hits: Vec<Hit>,
    current: Option<Hit>,
    /// The hit in a message of the user that has to be scrolled into view when it is drawn.
    revealed: Option<Hit>,
    searching: Option<Task<()>>,
}

struct Found {
    /// The length of the text that was searched, which changes while Hermes writes.
    length: usize,
    /// The part of a reply that has it, and the place within.
    places: Vec<(usize, Range<usize>)>,
}

#[derive(Clone, Debug, PartialEq)]
struct Hit {
    key: u64,
    part: usize,
    range: Range<usize>,
}

/// The hits in a message of the user.
#[derive(Default)]
pub struct Marks {
    pub all: Vec<(Range<usize>, HighlightStyle)>,
    /// The one that has to be scrolled into view now.
    pub revealed: Option<Range<usize>>,
}

/// What the search does next.
pub enum Step {
    More,
    /// Text is being formatted or read.
    Wait,
    Done,
}

/// A message that can be searched, as it was written.
pub enum Written<'a> {
    User(&'a str),
    /// It is formatted before it is shown.
    Reply(&'a str),
}

/// A view with messages that can be searched.
pub trait Searched: Sized + 'static {
    const PLACEHOLDER: &'static str;

    /// Closes what is in the place of the messages.
    fn show_messages(&mut self, _: &mut Context<Self>) {}
    fn finder(&self) -> Option<&Finder>;
    fn finder_mut(&mut self) -> &mut Option<Finder>;
    /// How many entries there are, also those that aren't searched.
    fn count(&self) -> usize;
    fn key(&self, index: usize) -> u64;
    /// The message of an entry. A notice has none.
    fn written(&self, index: usize) -> Option<Written<'_>>;
    /// What is shown of a message of the user.
    fn words(text: &str) -> String {
        text.to_owned()
    }
    fn replies(&self) -> &HashMap<u64, Reply>;
    fn format_reply(&mut self, key: u64, text: &str, cx: &mut Context<Self>);
    /// Whether there are older messages that aren't here.
    fn has_older(&self) -> bool;
    /// Reads some of these, unless that isn't possible now.
    fn read_older(&mut self, cx: &mut Context<Self>) -> bool;
    fn scroll_to(&mut self, place: ListOffset, cx: &mut Context<Self>);
    /// Draws the messages again.
    fn draw_again(&self, cx: &mut Context<Self>);
    fn focus_box(&self, window: &mut Window, cx: &mut Context<Self>);

    fn open_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_messages(cx);
        if self.finder().is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(Self::PLACEHOLDER));
            cx.subscribe_in(&input, window, |this, input, event, _, cx| match event {
                InputEvent::Change => {
                    let query = input.read(cx).value().trim().to_owned();
                    this.set_query(query, cx);
                }
                InputEvent::PressEnter { shift, .. } => this.go_to_hit(!shift, cx),
                _ => {}
            })
            .detach();
            *self.finder_mut() = Some(Finder {
                input,
                query: String::new(),
                found: HashMap::new(),
                hits: Vec::new(),
                current: None,
                revealed: None,
                searching: None,
            });
            cx.notify();
        }
        if let Some(finder) = self.finder() {
            finder.input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
    }

    fn close_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_query(String::new(), cx);
        *self.finder_mut() = None;
        self.focus_box(window, cx);
        self.draw_again(cx);
    }

    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(finder) = self.finder_mut() else { return };
        if finder.query == query {
            return;
        }
        finder.query = query;
        finder.current = None;
        finder.searching = None;
        finder.hits.clear();
        let marked = std::mem::take(&mut finder.found);
        for key in marked.into_iter().filter(|(_, found)| !found.places.is_empty()).map(|(key, _)| key) {
            for part in self.replies().get(&key).into_iter().flat_map(|reply| reply.parts.iter()) {
                if let ReplyPart::Text { state, .. } = part {
                    state.update(cx, |state, cx| state.clear_range_highlights(cx));
                }
            }
        }
        self.search_again(cx);
        self.draw_again(cx);
    }

    /// Searches what has changed or come since the last time.
    fn search_again(&mut self, cx: &mut Context<Self>) {
        let Some(finder) = self.finder_mut() else { return };
        if finder.searching.is_some() || finder.query.is_empty() {
            return;
        }
        finder.searching = Some(cx.spawn(async move |this, cx| {
            let mut pause = DELAY;
            loop {
                cx.background_executor().timer(pause).await;
                let Ok(step) = this.update(cx, |this, cx| this.search_step(cx)) else { return };
                pause = match step {
                    Step::More => Duration::from_millis(1),
                    Step::Wait => Duration::from_millis(8),
                    Step::Done => return,
                };
            }
        }));
    }

    fn search_step(&mut self, cx: &mut Context<Self>) -> Step {
        let start = Instant::now();
        let Some(query) = self.finder().map(|finder| finder.query.clone()) else { return Step::Done };
        let mut is_waiting = false;
        let mut has_news = false;
        // The user sees the last messages first.
        for index in (0..self.count()).rev() {
            let key = self.key(index);
            let Some(written) = self.written(index) else { continue };
            let (Written::User(text) | Written::Reply(text)) = written;
            let Some(finder) = self.finder() else { return Step::Done };
            if finder.found.get(&key).is_some_and(|found| found.length == text.len()) {
                continue;
            }
            let length = text.len();
            let places = if let Written::User(text) = written {
                find(&Self::words(text), &query).into_iter().map(|range| (0, range)).collect()
            } else if may_have(text, &query) {
                if !self.replies().contains_key(&key) {
                    let text = text.to_owned();
                    self.format_reply(key, &text, cx);
                }
                match self.search_reply(key, &query, cx) {
                    Some(places) => places,
                    None => {
                        is_waiting = true;
                        continue;
                    }
                }
            } else {
                Vec::new()
            };
            let Some(finder) = self.finder_mut() else { return Step::Done };
            let had_some = finder.found.insert(key, Found { length, places: places.clone() });
            has_news |= !places.is_empty() || had_some.is_some_and(|it| !it.places.is_empty());
            if start.elapsed() > STEP {
                self.collect_hits(has_news, cx);
                return Step::More;
            }
        }
        self.collect_hits(has_news, cx);
        if is_waiting {
            return Step::Wait;
        }
        if self.read_older(cx) {
            return Step::Wait;
        }
        if let Some(finder) = self.finder_mut() {
            finder.searching = None;
        }
        cx.notify();
        Step::Done
    }

    /// Looks through a reply as it is drawn, unless that isn't ready.
    fn search_reply(&self, key: u64, query: &str, cx: &App) -> Option<Vec<(usize, Range<usize>)>> {
        let mut places = Vec::new();
        for (part, content) in self.replies().get(&key)?.parts.iter().enumerate() {
            let ReplyPart::Text { state, .. } = content else { continue };
            let state = state.read(cx);
            if state.is_parsing() {
                return None;
            }
            places.extend(find(state.rendered_text().as_str(), query).into_iter().map(|range| (part, range)));
        }
        Some(places)
    }

    fn collect_hits(&mut self, has_news: bool, cx: &mut Context<Self>) {
        if !has_news {
            return;
        }
        let keys = (0..self.count()).map(|index| self.key(index)).collect::<Vec<_>>();
        let Some(finder) = self.finder_mut() else { return };
        let found = &finder.found;
        let hits = keys.into_iter().flat_map(|key| {
            let places = found.get(&key).map_or(&[][..], |found| &found.places);
            places.iter().map(move |(part, range)| Hit { key, part: *part, range: range.clone() })
        });
        finder.hits = hits.collect();
        let is_first = finder.current.is_none();
        if finder.current.as_ref().is_none_or(|current| !finder.hits.contains(current)) {
            finder.current = finder.hits.last().cloned();
        }
        self.mark_hits(cx);
        if is_first {
            self.reveal_hit(cx);
        }
        self.draw_again(cx);
    }

    /// Goes to the hit before or after the current one, and around at the ends.
    fn go_to_hit(&mut self, is_before: bool, cx: &mut Context<Self>) {
        let Some(finder) = self.finder_mut() else { return };
        let Some(index) = finder.position() else { return };
        let count = finder.hits.len();
        let next = if is_before { index + count - 1 } else { index + 1 } % count;
        finder.current = finder.hits.get(next).cloned();
        self.mark_hits(cx);
        self.reveal_hit(cx);
        self.draw_again(cx);
    }

    /// Colors the hits in the replies. The user's messages get theirs when they are drawn.
    fn mark_hits(&self, cx: &mut Context<Self>) {
        let Some(finder) = self.finder() else { return };
        let theme = Theme::of(cx);
        for (&key, found) in finder.found.iter().filter(|(_, found)| !found.places.is_empty()) {
            let Some(reply) = self.replies().get(&key) else { continue };
            for (part, content) in reply.parts.iter().enumerate() {
                let ReplyPart::Text { state, .. } = content else { continue };
                let marks = found.places.iter().filter(|(of, _)| *of == part).map(|(_, range)| {
                    let (background, text) = finder.colors(key, part, range, theme);
                    RangeHighlight::new(range.clone(), background).with_foreground(text)
                });
                let marks = marks.collect::<Vec<_>>();
                // It fails if the text has changed since, and then it is searched again.
                state.update(cx, |state, cx| state.set_range_highlights(marks, cx).ok());
            }
        }
    }

    fn reveal_hit(&mut self, cx: &mut Context<Self>) {
        let Some(hit) = self.finder().and_then(|finder| finder.current.clone()) else { return };
        let Some(item_ix) = (0..self.count()).position(|index| self.key(index) == hit.key) else { return };
        let mut offset_in_item: Pixels = px(0.);
        if let Some(reply) = self.replies().get(&hit.key) {
            offset_in_item = reply.heights.borrow().above(hit.part);
            if let Some(ReplyPart::Text { state, .. }) = reply.parts.get(hit.part) {
                state.update(cx, |state, cx| state.reveal_range(hit.range.clone(), cx).ok());
            }
        } else if let Some(finder) = self.finder_mut() {
            finder.revealed = Some(hit);
        }
        // Only what is close to the view is drawn, and only that can scroll itself into it.
        self.scroll_to(ListOffset { item_ix, offset_in_item }, cx);
    }

    /// The marks in a message of the user, which is about to be drawn.
    fn hits_in(&mut self, key: u64, theme: Theme) -> Marks {
        let Some(finder) = self.finder_mut() else { return Marks::default() };
        let revealed = finder.revealed.take_if(|hit| hit.key == key).map(|hit| hit.range);
        let places = finder.found.get(&key).map_or(&[][..], |found| &found.places);
        let marks = places.iter().map(|(part, range)| {
            let (background, text) = finder.colors(key, *part, range, theme);
            let style = HighlightStyle {
                background_color: Some(background),
                color: Some(text),
                ..Default::default()
            };
            (range.clone(), style)
        });
        Marks { all: marks.collect(), revealed }
    }

    fn finder_bar(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let finder = self.finder()?;
        let count = finder.hits.len();
        let is_searching = finder.searching.is_some();
        let is_partial = !is_searching && !finder.query.is_empty() && self.has_older();
        let place: Option<SharedString> = match finder.position() {
            _ if finder.query.is_empty() => None,
            Some(index) => Some(format!("{} of {count}", index + 1).into()),
            // Without a message, nothing was read yet.
            None if is_searching || self.count() == 0 => None,
            None => Some("Not found".into()),
        };
        let go = |id: &'static str, icon, tip: &'static str, is_before: bool| {
            let button = Button::new(id).ghost().xsmall().icon(icon).tooltip(tip).disabled(count == 0);
            button.on_click(cx.listener(move |this, _, _, cx| this.go_to_hit(is_before, cx)))
        };
        let close = Button::new("close-find").ghost().xsmall().icon(IconName::Close).tooltip("Close (Esc)");
        let icon = Icon::new(IconName::Search).xsmall().text_color(theme.muted);
        let bar = column()
            .flex()
            .items_center()
            .gap_1()
            .child(div().flex_1().min_w_0().child(Input::new(&finder.input).small().prefix(icon)))
            .children(is_searching.then(|| div().px_1().child(loader(12., theme.accent))))
            .children(
                place.map(|place| div().flex_none().px_1().text_xs().text_color(theme.muted).child(place)),
            )
            // The first message says why, and has the button that helps.
            .children(is_partial.then(|| {
                let tip = "The older messages couldn't be read, so only the newer ones were searched";
                let sign = Icon::new(IconName::TriangleAlert).xsmall().text_color(theme.warning);
                div().id("partial").flex_none().tooltip(title_tooltip(tip.into())).child(sign)
            }))
            .child(go("before", IconName::ChevronUp, "Before (Enter)", true))
            .child(go("after", IconName::ChevronDown, "After (Shift+Enter)", false))
            .child(close.on_click(cx.listener(|this, _, window, cx| this.close_finder(window, cx))));
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .h(BAR_HEIGHT)
                .px_5()
                .border_b_1()
                .border_color(theme.border)
                .capture_action(cx.listener(|this, _: &Escape, window, cx| this.close_finder(window, cx)))
                .child(bar),
        )
    }
}

impl Finder {
    /// The entries are others now, although they can have the same keys.
    pub fn forget(&mut self) {
        self.found.clear();
        self.hits.clear();
        self.current = None;
    }

    fn position(&self) -> Option<usize> {
        let current = self.current.as_ref()?;
        self.hits.iter().position(|hit| hit == current)
    }

    /// The color behind a hit, and that of its letters. Those of code can't be read on it.
    fn colors(&self, key: u64, part: usize, range: &Range<usize>, theme: Theme) -> (Hsla, Hsla) {
        match &self.current {
            Some(it) if it.key == key && it.part == part && it.range == *range => {
                (theme.highlight, theme.on_highlight())
            }
            _ => (theme.hit(), theme.text),
        }
    }
}

/// Where `query` is in `text`, whether its letters are large or small.
fn find(text: &str, query: &str) -> Vec<Range<usize>> {
    let query = folded(query).0;
    if query.is_empty() {
        return Vec::new();
    }
    let (letters, places) = folded(text);
    let found = letters.match_indices(&query).map(|(start, _)| {
        // A letter can become more than one, so the end is that of the last whole one.
        let last = places[start + query.len() - 1];
        places[start]..last + text[last..].chars().next().map_or(0, char::len_utf8)
    });
    found.collect()
}

/// The text in small letters and with simple spaces, and for each byte the place of its letter in `text`.
fn folded(text: &str) -> (String, Vec<usize>) {
    let mut letters = String::with_capacity(text.len());
    let mut places = Vec::with_capacity(text.len());
    for (index, letter) in text.char_indices() {
        if letter.is_whitespace() {
            letters.push(' ');
        } else {
            letters.extend(letter.to_lowercase());
        }
        places.resize(letters.len(), index);
    }
    (letters, places)
}

/// Whether a reply can have the words once it is formatted. That takes much longer than this, and most
/// replies don't have them. Marks between the letters don't count here, since formatting takes some away.
fn may_have(markdown: &str, query: &str) -> bool {
    let letters = |text: &str| {
        text.chars().filter(|it| it.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>()
    };
    // Addresses of links aren't shown, and neither are the names of some characters.
    let has_hidden = markdown.contains("](") || markdown.contains('<') || markdown.contains('&');
    has_hidden || letters(markdown).contains(&letters(query))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::{self, with_cursor};
    use proptest::prelude::*;

    #[test]
    fn finds_words() {
        let words = |text: &str, query: &str| -> Vec<String> {
            find(text, query).into_iter().map(|range| text[range].to_owned()).collect()
        };
        assert_eq!(words("The test tests a Test.", "test"), ["test", "test", "Test"]);
        assert_eq!(words("Réunion à l'ÉCOLE", "école"), ["ÉCOLE"]);
        assert_eq!(words("one\ntwo", "ONE two"), ["one\ntwo"]);
        assert_eq!(words("in İstanbul", "i"), ["i", "İ"]);
        assert!(words("text", "").is_empty() && words("text", "other").is_empty());
    }

    #[test]
    fn skips_only_replies_without_the_words() {
        assert!(may_have("Here is the **fix**, with `code`", "fix, with code"));
        assert!(may_have("[Here](https://example.com) it is", "here it"));
        assert!(may_have("a -> b", "->"));
        assert!(!may_have("Here is the fix", "other"));
    }

    proptest! {
        #[test]
        fn finds_what_is_there((text, start) in with_cursor(random::text(&["Straße", "I", "i\u{307}"])), length in 1..5_usize) {
            let query = text[start..].chars().take(length).collect::<String>();
            let hits = find(&text, &query);
            prop_assert_eq!(hits.is_empty(), query.is_empty());
            for hit in hits {
                prop_assert!(folded(&text[hit]).0.contains(&folded(&query).0));
            }
        }
    }
}
