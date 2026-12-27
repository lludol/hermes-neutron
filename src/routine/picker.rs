//! A list in a popup with a search, of things that have a name and a line about them: the templates for a new routine,
//! and the skills of a profile. It looks like the list of the models.

use crate::theme::{Theme, icon_slot, loader, title_tooltip};
use gpui::{
    Context, Entity, EventEmitter, ListAlignment, ListState, Rems, SharedString, Window, div, list,
    prelude::*, rems,
};
use gpui_kit::component::{
    Icon, IconName, Sizable,
    input::{Input, InputEvent, InputState},
};
use std::rc::Rc;

const HEIGHT: Rems = rems(25.);

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: SharedString,
    pub title: SharedString,
    pub about: SharedString,
    /// It is turned off in Hermes.
    pub is_off: bool,
}

/// What the list is of.
#[derive(Clone, Copy, PartialEq)]
pub enum Of {
    /// One is taken, and the list closes.
    Templates,
    /// Several can be ticked.
    Skills,
}

impl Of {
    fn search(self) -> &'static str {
        if self == Self::Templates { "Search templates" } else { "Search skills" }
    }

    fn nothing(self, is_searched: bool) -> &'static str {
        match (self, is_searched) {
            (Self::Templates, _) => "No template found",
            (Self::Skills, true) => "No skill found",
            (Self::Skills, false) => "This profile has no skills",
        }
    }

    /// The most lines of the text about each one.
    fn lines(self) -> usize {
        if self == Self::Templates { 2 } else { 1 }
    }
}

/// The user clicked on one.
pub struct Picked(pub SharedString);

pub struct Picker {
    of: Of,
    search: Entity<InputState>,
    /// They are missing while Hermes is being asked.
    items: Option<Rc<Vec<Item>>>,
    error: Option<SharedString>,
    chosen: Vec<SharedString>,
    /// The numbers of those that the search finds.
    rows: Vec<usize>,
    /// The rows are as high as their text, so that the gaps between them are the same.
    scroll: ListState,
}

impl EventEmitter<Picked> for Picker {}

/// Those that have all words of the search. The ones with all of them in their name come first.
fn find(items: &[Item], search: &str) -> Vec<usize> {
    let words: Vec<_> = search.split_whitespace().map(str::to_lowercase).collect();
    let has_all = |text: String| words.iter().all(|word| text.contains(word));
    let is_named = |item: &Item| has_all(item.title.to_lowercase());
    let found = items.iter().enumerate();
    let found = found.filter(|(_, it)| has_all(format!("{} {}", it.title, it.about).to_lowercase()));
    let (mut named, others): (Vec<_>, Vec<_>) = found.partition(|(_, item)| is_named(item));
    named.extend(others);
    named.into_iter().map(|(index, _)| index).collect()
}

impl Picker {
    pub fn new(of: Of, chosen: Vec<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(of.search()));
        search.update(cx, |search, cx| search.focus(window, cx));
        cx.subscribe(&search, |this, _, event, cx| {
            if let InputEvent::Change = event {
                this.list(cx);
            }
        })
        .detach();
        // It scrolls only as far as rows were measured, so those of one more page are.
        let page = HEIGHT.to_pixels(window.rem_size());
        let scroll = ListState::new(0, ListAlignment::Top, page);
        Self { of, search, items: None, error: None, chosen, rows: Vec::new(), scroll }
    }

    /// Takes over what there is, or why that isn't known.
    pub fn set_items(&mut self, items: Result<Rc<Vec<Item>>, SharedString>, cx: &mut Context<Self>) {
        match items {
            // The same list, read again, stays where the user scrolled to.
            Ok(items) if self.items.as_ref() == Some(&items) => self.error = None,
            Ok(items) => {
                (self.items, self.error) = (Some(items), None);
                self.list(cx);
            }
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    pub fn set_chosen(&mut self, chosen: Vec<SharedString>, cx: &mut Context<Self>) {
        self.chosen = chosen;
        cx.notify();
    }

    fn list(&mut self, cx: &mut Context<Self>) {
        let search = self.search.read(cx).value();
        self.rows = self.items.as_ref().map(|items| find(items, &search)).unwrap_or_default();
        self.scroll.reset(self.rows.len());
        cx.notify();
    }

    fn row(&self, index: usize, theme: Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let item = self.items.as_ref()?.get(*self.rows.get(index)?)?.clone();
        let is_chosen = self.chosen.contains(&item.id);
        // One that is turned off can still be taken away.
        let can_pick = !item.is_off || is_chosen;
        let mark = icon_slot()
            .when(is_chosen, |it| it.child(Icon::new(IconName::Check).xsmall().text_color(theme.accent)));
        let about = match item.is_off {
            true => "Turned off".into(),
            false => item.about.clone(),
        };
        let has_marks = self.of == Of::Skills;
        let about = div()
            .when(has_marks, |about| about.pl_6())
            .text_xs()
            .line_height(rems(1.))
            .text_color(theme.muted)
            .line_clamp(self.of.lines())
            .text_ellipsis()
            .child(about);
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .line_height(rems(1.25))
            .children(has_marks.then_some(mark))
            .child(div().flex_1().min_w_0().truncate().child(item.title.clone()))
            // Only the name is dimmed, so that the reason below it can be read.
            .when(!can_pick, |title| title.opacity(0.45));
        let tooltip = [&*item.title, &*item.about].join("\n");
        let row = div()
            .id(SharedString::from(format!("item-{}", item.id)))
            .min_h(rems(2.75))
            .w_full()
            .px_2()
            .py_1()
            .rounded_md()
            .tooltip(title_tooltip(tooltip.trim().to_owned().into()))
            .child(title)
            .child(about);
        Some(match can_pick {
            false => row,
            true => row
                .cursor_pointer()
                .hover(|style| style.bg(theme.hover))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(Picked(item.id.clone())))),
        })
    }
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let note = |text: SharedString| {
            div().flex_1().flex().items_center().justify_center().text_color(theme.muted).child(text)
        };
        let is_searched = !self.search.read(cx).value().trim().is_empty();
        let list = list(
            self.scroll.clone(),
            cx.processor(move |this, index: usize, _, cx| {
                div().w_full().children(this.row(index, theme, cx)).into_any_element()
            }),
        );
        div()
            .w(rems(26.25))
            .h(HEIGHT)
            .flex()
            .flex_col()
            .gap_2()
            .text_sm()
            .child(
                Input::new(&self.search)
                    .small()
                    .cleanable(true)
                    .prefix(Icon::new(IconName::Search).small().text_color(theme.muted)),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| div().flex_none().px_2().text_xs().text_color(theme.error).child(error)),
            )
            .map(|view| match (&self.items, self.rows.is_empty()) {
                (None, _) if self.error.is_some() => view,
                (None, _) => view.child(note("".into()).child(loader(16., theme.muted))),
                (Some(_), true) => view.child(note(self.of.nothing(is_searched).into())),
                (Some(_), false) => view.child(list.flex_1().min_h_0()),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_names_before_descriptions() {
        let item = |title: &'static str, about: &'static str| Item {
            id: title.into(),
            title: title.into(),
            about: about.into(),
            is_off: false,
        };
        let items = [item("Mail", "Reads the calendar"), item("Calendar", "Your week"), item("News", "")];
        assert_eq!(find(&items, ""), [0, 1, 2]);
        assert_eq!(find(&items, "CAL"), [1, 0]);
        assert_eq!(find(&items, "week cal"), [1]);
        assert!(find(&items, "nothing").is_empty());
    }
}
