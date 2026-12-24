//! The list of agents that opens when the user types an `@`, and what it puts into the message.
//!
//! It only writes. Who is asked is decided by the text that is sent, as Hermes reads it: `mentions` in
//! `src/room/state.rs`.

use super::{
    RoomView,
    state::{Named, is_in_handle, mentions},
    view::member_line,
};
use crate::{
    groups::rooms::Member,
    theme::{Theme, groups_icon, scaled, title_tooltip},
};
use gpui::{
    Bounds, Context, Div, EntityInputHandler, MouseButton, MouseDownEvent, Pixels, ScrollHandle,
    SharedString, Window, deferred, div, prelude::*, px, rems,
};
use gpui_kit::{
    base::ElementExt,
    component::{
        Sizable, ThemeStyled,
        input::{Enter, Escape, IndentInline, MoveDown, MoveUp},
    },
};
use std::{cell::Cell, ops::Range, rc::Rc};

/// What Hermes takes for all agents. No agent can have this handle.
const EVERYONE: SharedString = SharedString::new_static("all");

#[derive(Default)]
pub struct Picker {
    open: Option<Open>,
    /// Where the `@` is whose list the user closed. It stays closed for this word.
    closed_at: Option<usize>,
    /// Where the message box is in the window. The list is above it.
    place: Rc<Cell<Bounds<Pixels>>>,
}

/// The list while it is there.
#[derive(Default)]
struct Open {
    /// Where the `@` is.
    start: usize,
    /// What the user typed after it.
    query: String,
    /// The handle that the user went to. Before that, the first one is chosen.
    chosen: Option<SharedString>,
    /// What the button wrote. It goes again if the user takes nobody.
    written: &'static str,
    scroll: ScrollHandle,
}

/// Whether a word can begin after a text. An address such as `a@b.c` names nobody.
fn starts_word(before: &str) -> bool {
    let is_start = |it: char| it.is_whitespace() || "([{<\"'“‘„«".contains(it);
    before.chars().next_back().is_none_or(is_start)
}

/// Where the `@` of the word at the cursor is, and what is between the two.
fn word_at(text: &str, cursor: usize) -> Option<(usize, &str)> {
    let before = text.get(..cursor)?;
    let start = before.rfind('@')?;
    let query = &before[start + 1..];
    (starts_word(&before[..start]) && !query.contains(char::is_whitespace)).then_some((start, query))
}

/// The agents whose name or handle has a word that begins like this, the closest first. `None` is for all
/// agents together. It costs the most, so it is the last one, unless the user wrote its whole handle.
fn fitting<'a>(members: &'a [Member], query: &str) -> Vec<Option<&'a Member>> {
    let query = query.to_lowercase();
    let begins = |text: &str| {
        let text = text.to_lowercase();
        let mut places = text.match_indices(&query);
        places.any(|(index, _)| !text[..index].ends_with(char::is_alphanumeric))
    };
    let rank = |choice: &Option<&Member>| {
        let name = choice.map_or("Everyone", |member| &*member.name);
        let handle = handle(*choice).to_lowercase();
        match () {
            // Hermes would ask this one if the message was sent now.
            _ if handle == query => Some(0),
            _ if choice.is_none() => (begins(&handle) || begins(name)).then_some(3),
            _ if handle.starts_with(&query) => Some(1),
            _ if begins(&handle) || begins(name) => Some(2),
            _ => None,
        }
    };
    if members.is_empty() {
        return Vec::new();
    }
    let all = members.iter().map(Some).chain([None]);
    let mut found: Vec<_> = all.filter_map(|choice| Some((rank(&choice)?, choice))).collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, choice)| choice).collect()
}

fn handle(choice: Option<&Member>) -> SharedString {
    choice.map_or(EVERYONE, |member| member.handle.clone())
}

/// What to replace, and with what, so that the word at the cursor is this handle with one space after it. The
/// cursor belongs behind that.
fn insertion(
    members: &[Member],
    text: &str,
    start: usize,
    cursor: usize,
    handle: &str,
) -> (Range<usize>, String) {
    let rest = &text[cursor..];
    let whole = cursor + rest.find(|it| !is_in_handle(it)).unwrap_or(rest.len());
    let is_handle = |word: &&str| match &mentions(members, word)[..] {
        [(range, Named::Handle(_) | Named::Everyone)] => range.end == word.len(),
        _ => false,
    };
    // The cursor can be within a handle, which goes as a whole, but not a point after it. Any other word after
    // the cursor stays, and so does each one if the `@` was only just written before it.
    let word = &text[start..whole];
    let words = [word, word.trim_end_matches(['.', ':', '_', '-'])];
    let found = words.into_iter().find(is_handle).filter(|_| cursor > start + 1);
    let end = found.map_or(cursor, |word| cursor.max(start + word.len()));
    let has_space = text[end..].starts_with(' ');
    (start..end + usize::from(has_space), format!("@{handle} "))
}

impl RoomView {
    /// Who can be taken now. There is nobody if the list isn't open.
    fn choices(&self) -> Vec<Option<&Member>> {
        let members = self.room.as_ref().map(|room| &room.members[..]).unwrap_or_default();
        self.picker.open.as_ref().map(|open| fitting(members, &open.query)).unwrap_or_default()
    }

    pub(super) fn is_picking(&self) -> bool {
        !self.choices().is_empty()
    }

    /// Opens the list if the user typed, and changes or closes it after the text or the cursor changed.
    pub(super) fn look_for_mention(&mut self, is_typed: bool, cx: &mut Context<Self>) {
        if !is_typed && self.picker.open.is_none() && self.picker.closed_at.is_none() {
            return;
        }
        let composer = self.composer.read(cx);
        // What an input method is about to write isn't final, and can be marked like a selection.
        let is_composing = composer.is_composing();
        let is_cursor = composer.selected_range().is_empty() && composer.selections().len() == 1;
        let (text, cursor) = (composer.value(), composer.cursor());
        let word = word_at(&text, cursor).filter(|_| is_cursor || is_composing);
        self.picker.closed_at =
            self.picker.closed_at.filter(|at| word.is_some_and(|(start, _)| start == *at));
        let word = word.filter(|_| self.picker.closed_at.is_none());
        let members = self.room.as_ref().map(|room| &room.members[..]).unwrap_or_default();
        let word = word.map(|(start, query)| (start, query, !fitting(members, query).is_empty()));
        match (&mut self.picker.open, word) {
            (Some(open), Some((start, query, fits))) if open.start == start => {
                if open.query == query || !fits && is_composing {
                    return;
                }
                match fits {
                    true => {
                        (open.query, open.chosen) = (query.to_owned(), None);
                        open.scroll.scroll_to_item(0);
                    }
                    false => self.picker.open = None,
                }
            }
            (open, Some((start, query, true))) if is_typed => {
                *open = Some(Open { start, query: query.to_owned(), ..Default::default() });
            }
            (None, _) => return,
            (open, _) => *open = None,
        }
        cx.notify();
    }

    /// Replaces a part of the message, as one step for “Undo”, and leaves the cursor behind it.
    fn rewrite(&mut self, range: Range<usize>, new: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |composer, cx| {
            // Otherwise the new text would replace what an input method wrote, and not this part.
            composer.unmark_text(window, cx);
            composer.begin_undo_group();
            composer.set_selected_range(range, cx);
            composer.replace(new.to_owned(), window, cx);
            composer.end_undo_group();
        });
    }

    /// Closes the list for this word, as the user wants it.
    fn dismiss_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.closed_at = self.picker.open.as_ref().map(|open| open.start);
        self.leave_picker(window, cx);
    }

    /// Closes the list and leaves the text as the user wrote it.
    pub(super) fn leave_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.picker.open.take() else { return };
        let end = open.start + 1;
        let written = end.saturating_sub(open.written.len())..end;
        let is_there = self.composer.read(cx).value().get(written.clone()) == Some(open.written);
        if !open.written.is_empty() && open.query.is_empty() && is_there {
            self.rewrite(written, "", window, cx);
        }
        cx.notify();
    }

    /// Opens the list for the button, at the cursor, or closes it.
    pub(super) fn toggle_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_picking() {
            self.dismiss_picker(window, cx);
            return self.focus(window, cx);
        }
        let composer = self.composer.read(cx);
        let (text, cursor) = (composer.value(), composer.cursor());
        let members = self.room.as_ref().map(|room| &room.members[..]).unwrap_or_default();
        let word = word_at(&text, cursor).filter(|(_, query)| !fitting(members, query).is_empty());
        let open = match word {
            Some((start, query)) => Open { start, query: query.to_owned(), ..Default::default() },
            None => {
                let written = if starts_word(&text[..cursor]) { "@" } else { " @" };
                self.rewrite(cursor..cursor, written, window, cx);
                Open { start: cursor + written.len() - 1, written, ..Default::default() }
            }
        };
        (self.picker.open, self.picker.closed_at) = (Some(open), None);
        self.focus(window, cx);
        cx.notify();
    }

    fn take(&mut self, handle: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.picker.open.take() else { return };
        let composer = self.composer.read(cx);
        let (text, cursor) = (composer.value(), composer.cursor());
        let members = self.room.as_ref().map(|room| &room.members[..]).unwrap_or_default();
        if word_at(&text, cursor).is_some_and(|(start, _)| start == open.start) {
            let (range, new) = insertion(members, &text, open.start, cursor, handle);
            self.rewrite(range, &new, window, cx);
        }
        self.focus(window, cx);
        cx.notify();
    }

    /// The place of the chosen one in the list.
    fn chosen(&self, choices: &[Option<&Member>]) -> usize {
        let chosen = self.picker.open.as_ref().and_then(|open| open.chosen.clone());
        let is_it = |choice: &Option<&Member>| chosen.as_ref() == Some(&handle(*choice));
        choices.iter().position(is_it).unwrap_or(0)
    }

    /// Goes some places on, and around at the ends.
    fn step(&mut self, by: usize, cx: &mut Context<Self>) {
        let choices = self.choices();
        if choices.is_empty() {
            return;
        }
        cx.stop_propagation();
        // The keys are for the list of the input method then.
        if self.composer.read(cx).is_composing() {
            return;
        }
        let index = (self.chosen(&choices) + by) % choices.len();
        let chosen = handle(choices[index]);
        if let Some(open) = &mut self.picker.open {
            open.scroll.scroll_to_item(index);
            open.chosen = Some(chosen);
        }
        cx.notify();
    }

    /// Enter and Tab. They do nothing else while the list is open, so that no message goes out by mistake.
    fn take_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let choices = self.choices();
        if choices.is_empty() {
            return;
        }
        cx.stop_propagation();
        if !self.composer.read(cx).is_composing() {
            let handle = handle(choices[self.chosen(&choices)]);
            self.take(&handle, window, cx);
        }
    }

    /// Gives the message box the list and its keys.
    pub(super) fn with_picker(&self, composer: Div, theme: Theme, cx: &mut Context<Self>) -> Div {
        let place = self.picker.place.clone();
        composer
            .relative()
            .on_prepaint(move |bounds, _, _| place.set(bounds))
            .capture_action(cx.listener(|this, enter: &Enter, window, cx| {
                // With Shift, it is a new line as always.
                if !enter.shift {
                    this.take_chosen(window, cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| this.take_chosen(window, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(1, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                let count = this.choices().len();
                this.step(count.saturating_sub(1), cx);
            }))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.is_picking() && !this.composer.read(cx).is_composing() {
                    cx.stop_propagation();
                    this.dismiss_picker(window, cx);
                }
            }))
            .children(self.picker_list(theme, cx))
    }

    fn picker_list(&self, theme: Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let open = self.picker.open.as_ref()?;
        let choices = self.choices();
        let chosen = self.chosen(&choices);
        let rows = choices.iter().enumerate().map(|(index, choice)| {
            let handle = handle(*choice);
            let (line, about) = match choice {
                Some(member) => {
                    let machine = self.machine_of_namesake(member, cx);
                    let about = [member.name.to_string(), format!("@{handle}")];
                    let about = about.into_iter().chain(machine.as_ref().map(|it| it.to_string()));
                    (member_line(member, machine.clone(), theme), about.collect::<Vec<_>>().join(" · "))
                }
                None => {
                    let icon = groups_icon().small().text_color(theme.muted);
                    let icon =
                        div().flex().flex_none().items_center().justify_center().size(rems(1.5)).child(icon);
                    let about = div().min_w_0().truncate().text_xs().text_color(theme.muted);
                    let line = div().flex().items_center().gap_2().max_w_full();
                    let line = line.child(icon).child("Everyone").child(about.child(format!("@{handle}")));
                    (line, "Everyone in this group".to_owned())
                }
            };
            let taken = handle.clone();
            div()
                .id(SharedString::from(format!("mention-{handle}")))
                .flex()
                .flex_none()
                .items_center()
                .h(rems(2.))
                .px_1()
                .rounded_md()
                .cursor_pointer()
                .tooltip(title_tooltip(about.into()))
                .when(index == chosen, |row| row.bg(theme.hover))
                // The cursor stays in the text.
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                // There is one chosen row, for the pointer and the keys. It doesn't follow a pointer that rests.
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    let Some(open) = this.picker.open.as_mut() else { return };
                    if open.chosen.as_ref() != Some(&handle) {
                        open.chosen = Some(handle.clone());
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| this.take(&taken, window, cx)))
                .child(line)
        });
        let rows: Vec<_> = rows.collect();
        // With the space around it, it ends below the top of the window.
        let height = (self.picker.place.get().top() - scaled(px(16.), cx) - px(8.)).clamp(px(64.), px(420.));
        let list = div()
            .id("mentions")
            .flex()
            .flex_col()
            .max_h(height)
            .overflow_y_scroll()
            .track_scroll(&open.scroll)
            .children(rows);
        let list = div().w(rems(24.)).max_w_full().p_1().popover_style(cx).occlude().child(list);
        // A press on a blank place doesn't take the cursor away. In the box, the button closes the list itself.
        let list = list.on_mouse_down_out(cx.listener(|this, press: &MouseDownEvent, window, cx| {
            if !this.picker.place.get().contains(&press.position) {
                this.leave_picker(window, cx);
            }
        }));
        let place = div().absolute().left_0().bottom_full().w_full().pb_2().child(list);
        (!choices.is_empty()).then(|| deferred(place))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::groups::rooms::{members, tests::room};
    use serde_json::json;

    #[test]
    fn finds_the_word_at_the_cursor() {
        // The cursor is where the line is.
        let word = |text: &str| {
            let cursor = text.find('|').unwrap();
            let text = text.replace('|', "");
            word_at(&text, cursor).map(|(start, query)| (start, query.to_owned()))
        };
        let found = |start: usize, query: &str| Some((start, query.to_owned()));
        assert_eq!(word("@|"), found(0, ""));
        assert_eq!(word("Hi @he|r and"), found(3, "he"));
        assert_eq!(word("Hi\n@her|"), found(3, "her"));
        assert_eq!(word("é (@hé|"), found(4, "hé"));
        assert_eq!(word("@hermes and @s|"), found(12, "s"));
        for text in ["|@her", "@her |", "@her\n|", "Hi|", "a@b.c|", "a@|", "@a@b|", "https://b.c/@a|", "|"] {
            assert_eq!(word(text), None, "{text}");
        }
        assert_eq!(word_at("é@", 1), None, "within a letter");
    }

    #[test]
    fn finds_agents_by_name_and_handle() {
        let members = room().members;
        let find = |query: &str| {
            let found = fitting(&members, query).into_iter().map(handle);
            found.map(|it| it.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(find(""), ["hermes", "hermes-server", "all"]);
        assert_eq!(find("HER"), ["hermes", "hermes-server"]);
        assert_eq!(find("ser"), ["hermes-server"], "a word within the handle");
        assert_eq!(find("hom"), ["hermes"], "a word of the name");
        assert_eq!((find("al"), find("every")), (vec!["all".into()], vec!["all".into()]));
        assert_eq!((find("mes"), find("hermes-x")), (vec![], vec![]));
        assert!(fitting(&[], "").is_empty());
    }

    #[test]
    fn the_whole_handle_comes_before_longer_ones() {
        let row =
            |id: &str| json!({"member_id": id, "profile": id, "handle": id, "target": {"kind": "local"}});
        let members = members(&json!([row("shop-old"), row("my-shop"), row("shop")]));
        let found = fitting(&members, "shop").into_iter().map(handle).collect::<Vec<_>>();
        assert_eq!(found, ["shop", "shop-old", "my-shop"]);
    }

    #[test]
    fn everyone_comes_after_all_agents_that_fit() {
        let row = |handle: &str, name: &str| {
            json!({"member_id": handle, "profile": handle, "handle": handle, "display_name": name,
                "target": {"kind": "local"}})
        };
        let members = members(&json!([row("research", "Alice"), row("shop", "Allan")]));
        let find = |query: &str| fitting(&members, query).into_iter().map(handle).collect::<Vec<_>>();
        assert_eq!(find("a"), ["research", "shop", "all"]);
        assert_eq!(find("al"), ["research", "shop", "all"]);
        assert_eq!(find("all"), ["all", "shop"], "the whole word is what Hermes takes for all");
        assert_eq!(find("ali"), ["research"]);
    }

    #[test]
    fn puts_the_handle_in() {
        let members = room().members;
        let put = |text: &str| {
            let cursor = text.find('|').unwrap();
            let mut text = text.replace('|', "");
            let (start, _) = word_at(&text, cursor).unwrap();
            let (range, new) = insertion(&members, &text, start, cursor, "hermes");
            let cursor = range.start + new.len();
            text.replace_range(range, &new);
            text.insert(cursor, '|');
            text
        };
        assert_eq!(put("@|"), "@hermes |");
        assert_eq!(put("Hi @he| there"), "Hi @hermes |there", "there is a space already");
        assert_eq!(put("Hi @|there"), "Hi @hermes |there", "the word after it stays");
        assert_eq!(put("é\n@h|\nnext"), "é\n@hermes |\nnext");
        assert_eq!(put("@hermes-server and @H|, now"), "@hermes-server and @hermes |, now");
        assert_eq!(put("Ask @her|mes-server now"), "Ask @hermes |now", "within another handle");
        assert_eq!(put("Ask @her|mit now"), "Ask @hermes |mit now", "not a handle");
        assert_eq!(put("@|@hermes-server"), "@hermes |@hermes-server");
        assert_eq!(put("@|all files are ready"), "@hermes |all files are ready", "a word of the user");
        assert_eq!(put("@|hermes-server is slow"), "@hermes |hermes-server is slow");
        assert_eq!(put("Ask @her|mes. Then"), "Ask @hermes |. Then", "the point isn't a part of the handle");
        assert_eq!(put("Ask @her|mes-server: go"), "Ask @hermes |: go");
        assert_eq!(put("Ask @hermes-|"), "Ask @hermes |", "nothing before the cursor stays");
    }
}
