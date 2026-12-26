//! How long the copies stay of files that the user opened, how much space they use, and a way to delete them now.

use super::{Choices, card, choice, choices, section};
use crate::{
    ago::now,
    ask,
    attachment::readable_size,
    files::{Copies, Overview, Rule},
    preferences::{Keep, Preferences},
    store,
    theme::{Theme, loader},
};
use gpui::{Context, Entity, SharedString, Task, Window, div, prelude::*, rems};
use gpui_kit::component::{
    Disableable, Sizable, button::Button, searchable_list::SearchableListItem, select::Select,
};

impl SearchableListItem for Keep {
    type Value = Self;

    fn title(&self) -> SharedString {
        match self.days() {
            days if *self == Self::default() => format!("{days} days (default)").into(),
            days => format!("{days} days").into(),
        }
    }

    fn value(&self) -> &Self {
        self
    }
}

pub struct Opened {
    keeps: Entity<Choices<Keep>>,
    /// What is there, once it is known.
    overview: Option<Overview>,
    problem: Option<SharedString>,
    is_clearing: bool,
    /// The user has cleared the files, so what is left needs a reason.
    was_cleared: bool,
    reading: Task<()>,
}

impl Opened {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let keeps = Preferences::of(cx).keeps_opened;
        let keeps = choices(Keep::ALL.into(), &keeps, window, cx, |it, keeps| it.keeps_opened = keeps);
        Copies::observe(cx, Self::read);
        let mut this = Self {
            keeps,
            overview: None,
            problem: None,
            is_clearing: false,
            was_cleared: false,
            reading: Task::ready(()),
        };
        this.read(cx);
        this
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let copies = Copies::of(cx);
        let reading = cx.background_spawn(async move { copies.overview() });
        self.reading = cx.spawn(async move |this, cx| {
            let (overview, problem) = reading.await;
            this.update(cx, |this, cx| {
                (this.overview, this.problem) = (Some(overview), problem);
                cx.notify();
            })
            .ok();
        });
    }

    /// Looks once more what is there, and asks only if something could be lost.
    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let copies = Copies::of(cx);
        let looking = cx.background_spawn(async move { copies.overview().0 });
        cx.spawn_in(window, async move |this, cx| {
            let overview = looking.await;
            this.update_in(cx, |this, window, cx| {
                let Some((text, more)) = question(&overview) else { return this.clear(false, cx) };
                let this = cx.weak_entity();
                let clear = move |with_edited, cx: &mut gpui::App| {
                    this.update(cx, |this, cx| this.clear(with_edited, cx)).ok();
                };
                ask::confirm_with("Clear opened files?", text, more, "Clear", window, cx, clear);
            })
            .ok();
        })
        .detach();
    }

    fn clear(&mut self, with_edited: bool, cx: &mut Context<Self>) {
        self.is_clearing = true;
        cx.notify();
        let copies = Copies::of(cx);
        let clearing =
            cx.background_spawn(async move { copies.clean(Rule::All { with_edited }, now() as u64) });
        cx.spawn(async move |this, cx| {
            clearing.await;
            this.update(cx, |this, _| (this.is_clearing, this.was_cleared) = (false, true)).ok();
            cx.update(Copies::changed);
        })
        .detach();
    }
}

fn files(count: usize, kind: &str) -> String {
    format!("{count} {kind}{}", if count == 1 { "file" } else { "files" })
}

/// What the user has to know before all copies are deleted, and what he can choose then.
fn question(overview: &Overview) -> Option<(String, Option<SharedString>)> {
    let mut lines = Vec::new();
    let (is_one, edited) = (overview.edited == 1, files(overview.edited, ""));
    if overview.edited > 0 {
        let (was, stays) = if is_one { ("was", "It stays") } else { ("were", "They stay") };
        lines.push(format!("{edited} {was} edited here. {stays}, unless you tick the box."));
    }
    if overview.unknown > 0 {
        let (is, it, was) = if overview.unknown == 1 { ("is", "it", "was") } else { ("are", "they", "were") };
        let old = files(overview.unknown, "older ");
        lines.push(format!("{old} {is} deleted too. The app can't tell whether {it} {was} edited."));
    }
    let more = match overview.edited {
        0 => None,
        1 => Some("Also delete the edited file".into()),
        count => Some(format!("Also delete the {count} edited files").into()),
    };
    (!lines.is_empty()).then(|| (lines.join("\n\n"), more))
}

/// How much is there, and why it is still there after it was cleared.
fn about(overview: &Overview, was_cleared: bool) -> String {
    if overview.files == 0 && overview.size == 0 {
        return "Nothing".into();
    }
    let mut parts = vec![readable_size(overview.size as usize)];
    if overview.edited > 0 {
        parts.push(files(overview.edited, "edited "));
    }
    let text = parts.join(" · ");
    match was_cleared && overview.files > overview.edited {
        true => format!("{text}. What you opened in the last 10 minutes stays for now."),
        false => text,
    }
}

impl Render for Opened {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let keeps = div().w(rems(16.)).max_w_full().child(Select::new(&self.keeps).small());
        let size = match &self.overview {
            Some(overview) => div().child(about(overview, self.was_cleared)),
            None => div().child("…"),
        };
        let problem = self.problem.clone().map(|problem| div().text_color(theme.error).child(problem));
        let is_empty = self.overview.as_ref().is_none_or(|it| it.files == 0 && it.size == 0);
        let show = Button::new("show-opened").small().outline().label("Show folder").disabled(is_empty);
        let show = show.on_click(|_, _, cx| {
            if let Ok(folder) = store::copies_folder() {
                cx.open_with_system(&folder);
            }
        });
        let clear = Button::new("clear-opened").small().outline().label("Clear now");
        let clear = clear
            .disabled(is_empty || self.is_clearing)
            .on_click(cx.listener(|this, _, window, cx| this.ask(window, cx)));
        let wait = self.is_clearing.then(|| loader(12., theme.accent));
        let buttons = div().flex().flex_wrap().items_center().gap_2().children(wait).child(show).child(clear);
        let rows = card(theme)
            .flex()
            .flex_col()
            .gap_3()
            .child(choice(
                "Delete opened files after",
                "Counted from the last time that you opened them here. Files that you edited are kept.",
                keeps,
                theme,
            ))
            .child(div().border_b_1().border_color(theme.border))
            .child(choice("Space used", div().child(size).children(problem), buttons, theme));
        let title =
            section("Opened files", Some("Copies on this computer. Files that you save stay."), theme);
        div().pt_4().flex().flex_col().gap_4().child(title).child(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overview(files: usize, edited: usize, unknown: usize) -> Overview {
        Overview { size: 2048, files, edited, unknown }
    }

    #[test]
    fn asks_only_if_something_could_be_lost() {
        assert_eq!(question(&overview(3, 0, 0)), None);
        let (text, more) = question(&overview(3, 1, 0)).unwrap();
        assert_eq!(text, "1 file was edited here. It stays, unless you tick the box.");
        assert_eq!(more.as_deref(), Some("Also delete the edited file"));
        let (text, more) = question(&overview(3, 0, 2)).unwrap();
        assert_eq!(text, "2 older files are deleted too. The app can't tell whether they were edited.");
        assert_eq!(more, None);
        let (text, _) = question(&overview(3, 2, 1)).unwrap();
        assert!(text.starts_with("2 files were edited") && text.contains("\n\n1 older file is deleted too."));
    }

    #[test]
    fn says_what_is_there() {
        assert_eq!(about(&Overview::default(), true), "Nothing");
        assert_eq!(about(&overview(3, 2, 0), false), "2 KB · 2 edited files");
        assert_eq!(about(&overview(2, 2, 0), true), "2 KB · 2 edited files");
        assert!(about(&overview(1, 0, 0), true).ends_with("stays for now."));
    }
}
