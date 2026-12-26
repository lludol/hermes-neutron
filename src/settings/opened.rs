//! How long the copies stay of files that the user opened, how much space they use, and a way to delete them now.

use super::{Choices, card, choice, choices, section};
use crate::{
    ago::now,
    ask,
    attachment::readable_size,
    files::{Clearing, Copies, Overview, folder_name, saved_folder},
    preferences::{Keep, Preferences},
    store,
    theme::{Theme, loader},
};
use gpui::{Context, Entity, SharedString, Task, Window, div, prelude::*, rems};
use gpui_kit::component::{
    Disableable, Sizable, button::Button, searchable_list::SearchableListItem, select::Select,
};

/// How many files a question names, and how many letters of a name it shows.
const MAX_NAMED: usize = 3;
const MAX_NAME: usize = 48;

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
    about: String,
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
        let place = saved_folder().map(|folder| format!(" in {}", folder_name(&folder))).unwrap_or_default();
        let mut this = Self {
            keeps,
            about: format!("Copies on this computer. Files that you saved{place} are never deleted."),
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

    /// Looks once more what is there, and says what goes before it does.
    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let copies = Copies::of(cx);
        let looking = cx.background_spawn(async move { copies.clearing(now() as u64) });
        cx.spawn_in(window, async move |this, cx| {
            let clearing = looking.await;
            this.update_in(cx, |_, window, cx| {
                let (text, more) = question(&clearing);
                let this = cx.weak_entity();
                let clear = move |with_edited, cx: &mut gpui::App| {
                    this.update(cx, |this, cx| this.clear(clearing.clone(), with_edited, cx)).ok();
                };
                ask::confirm_with("Clear opened files?", text, more, "Clear", window, cx, clear);
            })
            .ok();
        })
        .detach();
    }

    fn clear(&mut self, asked: Clearing, with_edited: bool, cx: &mut Context<Self>) {
        self.is_clearing = true;
        cx.notify();
        let copies = Copies::of(cx);
        let clearing = cx.background_spawn(async move { copies.clear(&asked, with_edited, now() as u64) });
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

/// Names the files for a question. Their endings stay, also if they are long.
fn named(names: &[String]) -> String {
    let short = |name: &String| {
        let letters = name.chars().map(|it| if it.is_control() { '_' } else { it }).collect::<Vec<_>>();
        if letters.len() <= MAX_NAME {
            return format!("“{}”", letters.iter().collect::<String>());
        }
        let (start, end) = (&letters[..MAX_NAME * 2 / 3], &letters[letters.len() - MAX_NAME / 3..]);
        format!("“{}…{}”", start.iter().collect::<String>(), end.iter().collect::<String>())
    };
    let mut parts = names.iter().take(MAX_NAMED).map(short).collect::<Vec<_>>();
    if names.len() > MAX_NAMED {
        parts.push(format!("{} more", names.len() - MAX_NAMED));
    }
    match parts.split_last() {
        Some((last, others)) if !others.is_empty() => format!("{} and {last}", others.join(", ")),
        _ => parts.concat(),
    }
}

/// What the user has to know before the copies are deleted, and what he can choose then.
fn question(clearing: &Clearing) -> (String, Option<SharedString>) {
    let size = readable_size(clearing.size as usize);
    let what = match clearing.files {
        // Only the rest of downloads that ended with the app.
        0 if clearing.size > 0 => format!("Unfinished downloads, {size}, are deleted. "),
        0 if clearing.edited.is_empty() => {
            "Nothing is deleted yet, since you opened these files in the last 10 minutes. ".into()
        }
        0 => String::new(),
        1 => format!("1 opened file, {size}, is deleted. "),
        count => format!("{count} opened files, {size}, are deleted. "),
    };
    let mut lines = vec![format!("{what}Files that you saved stay.")];
    if clearing.unknown > 0 {
        lines.push(match clearing.unknown {
            // All of them. “They” would be the saved ones here.
            1 if clearing.files == 1 => "The app can't tell whether the opened file was edited.".into(),
            count if count == clearing.files => {
                format!("The app can't tell whether the {count} opened files were edited.")
            }
            1 => "1 of them is older. The app can't tell whether it was edited.".into(),
            count => format!("{count} of them are older. The app can't tell whether they were edited."),
        });
    }
    let more = match clearing.edited.len() {
        0 => None,
        1 => Some("Also delete the edited file".into()),
        count => Some(format!("Also delete the {count} edited files").into()),
    };
    if more.is_some() {
        let is_one = clearing.edited.len() == 1;
        let (was, stays) = if is_one { ("was", "It stays") } else { ("were", "They stay") };
        let names = named(&clearing.edited);
        let was = if clearing.is_unsure { "may have been" } else { was };
        lines.push(format!("{names} {was} edited here. {stays}, unless you tick the box."));
    }
    (lines.join("\n\n"), more)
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
        let title = section("Opened files", Some(&self.about), theme);
        div().pt_4().flex().flex_col().gap_4().child(title).child(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overview(files: usize, edited: usize, unknown: usize) -> Overview {
        Overview { size: 2048, files, edited, unknown }
    }

    fn clearing(files: usize, unknown: usize, edited: &[&str]) -> Clearing {
        let edited = edited.iter().map(|name| (*name).to_owned()).collect();
        let mut clearing = Clearing::default();
        (clearing.files, clearing.size) = (files, files as u64 * 2048);
        (clearing.unknown, clearing.edited) = (unknown, edited);
        clearing
    }

    #[test]
    fn does_not_say_that_a_file_was_edited_if_the_record_is_lost() {
        let mut unsure = clearing(0, 0, &["a.txt"]);
        unsure.is_unsure = true;
        assert!(question(&unsure).0.contains("“a.txt” may have been edited here."));
        assert!(question(&clearing(0, 0, &["a.txt"])).0.contains("“a.txt” was edited here."));
    }

    #[test]
    fn says_what_goes_and_what_stays() {
        let ask = |files, unknown| question(&clearing(files, unknown, &[]));
        assert_eq!(
            ask(42, 0),
            ("42 opened files, 84 KB, are deleted. Files that you saved stay.".into(), None)
        );
        assert_eq!(ask(1, 0).0, "1 opened file, 2 KB, is deleted. Files that you saved stay.");
        assert!(ask(0, 0).0.starts_with("Nothing is deleted yet"));
        assert!(
            ask(3, 2).0.ends_with("\n\n2 of them are older. The app can't tell whether they were edited.")
        );
        assert!(ask(3, 1).0.ends_with("\n\n1 of them is older. The app can't tell whether it was edited."));
        assert!(ask(2, 2).0.ends_with("The app can't tell whether the 2 opened files were edited."));
        assert!(ask(1, 1).0.ends_with("The app can't tell whether the opened file was edited."));
        let mut parts = Clearing::default();
        parts.size = 2048;
        assert_eq!(question(&parts).0, "Unfinished downloads, 2 KB, are deleted. Files that you saved stay.");
    }

    #[test]
    fn names_the_edited_files() {
        let ask = |names: &[&str]| question(&clearing(0, 0, names));
        let (text, more) = ask(&["a.txt"]);
        let stays = "It stays, unless you tick the box.";
        assert_eq!(text, format!("Files that you saved stay.\n\n“a.txt” was edited here. {stays}"));
        assert_eq!(more.as_deref(), Some("Also delete the edited file"));
        let text = |names: &[&str]| ask(names).0.split_once("\n\n").unwrap().1.to_owned();
        assert!(text(&["a", "b"]).starts_with("“a” and “b” were edited here. They stay,"));
        assert!(text(&["a", "b", "c"]).starts_with("“a”, “b” and “c” were"));
        assert!(text(&["a", "b", "c", "d", "e"]).starts_with("“a”, “b”, “c” and 2 more were"));
        assert_eq!(ask(&["a", "b"]).1.as_deref(), Some("Also delete the 2 edited files"));
        let long = text(&[&format!("{}\n.pdf", "é".repeat(300))]);
        assert!(long.contains("é…é") && long.contains("é_.pdf” was") && long.chars().count() < 120, "{long}");
    }

    #[test]
    fn says_what_is_there() {
        assert_eq!(about(&Overview::default(), true), "Nothing");
        assert_eq!(about(&overview(3, 2, 0), false), "2 KB · 2 edited files");
        assert_eq!(about(&overview(2, 2, 0), true), "2 KB · 2 edited files");
        assert!(about(&overview(1, 0, 0), true).ends_with("stays for now."));
    }
}
