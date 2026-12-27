//! How the clean-up looks, at the end of the page of the chats in the settings.

use super::{Cleanup, Count, Stage, What, chats, list};
use crate::{
    ago::{ago, now},
    settings::{card, choice, section},
    theme::{Theme, beside_text, icon_slot, loader, profile_dot, profile_hue, title_tooltip},
};
use gpui::{AnyElement, Context, Div, SharedString, Window, div, prelude::*, rems, uniform_list};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    select::Select,
};
use std::ops::Range;

const ABOUT: &str = "Deletes many chats at once. Chats stay that are pinned, archived, unread or open, where Hermes \
    works, or where you wrote something that wasn't sent. So do groups and the inbox.";

/// How high a chat is in the list of names, and how many are seen at once, in rems.
const LINE: f32 = 1.75;
const MOST_LINES: usize = 8;

impl Cleanup {
    /// The profiles with their numbers. A click on one shows its chats.
    fn groups(&self, count: &Count, theme: Theme, cx: &mut Context<Self>) -> Div {
        let lines = count.groups.iter().enumerate().map(|(index, group)| {
            let is_open = self.open == Some(index);
            let icon = if is_open { IconName::ChevronDown } else { IconName::ChevronRight };
            let hue = group.chats.first().map_or(0., |chat| profile_hue(&chat.key.profile));
            let line = div()
                .id(("cleanup-profile", index))
                .flex()
                .items_center()
                .gap_2()
                .py_1()
                .px_2()
                .rounded_md()
                .cursor_pointer()
                .hover(|style| style.bg(theme.hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open = (this.open != Some(index)).then_some(index);
                    this.scroll = gpui::UniformListScrollHandle::new();
                    cx.notify();
                }))
                .child(icon_slot().child(Icon::new(icon).xsmall().text_color(theme.muted)))
                .child(beside_text().child(profile_dot(theme.tag(hue))))
                .child(
                    div()
                        .id("name")
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(group.name.clone())
                        .tooltip(title_tooltip(group.name.clone())),
                )
                .child(div().flex_none().text_color(theme.muted).child(chats(group.chats.len())));
            div()
                .flex()
                .flex_col()
                .child(line)
                .children(is_open.then(|| self.names(index, group.chats.len(), theme, cx)))
        });
        // The lines have space around them for the pointer, and their content starts where the card does.
        div().flex().flex_col().mx(rems(-0.5)).children(lines)
    }

    /// The names of the chats of a profile, the one that was used last first.
    fn names(
        &self,
        group: usize,
        count: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let height = LINE * count.min(MOST_LINES) as f32;
        let rows = uniform_list(
            ("cleanup-names", group),
            count,
            cx.processor(move |this, range: Range<usize>, _, _| {
                let Stage::Counted(count) = &this.stage else { return Vec::new() };
                let Some(group) = count.groups.get(group) else { return Vec::new() };
                let (now, rows) = (now(), range.filter_map(|index| Some((index, group.chats.get(index)?))));
                let rows = rows.map(|(index, chat)| {
                    let title = div().id(index).flex_1().min_w_0().truncate().child(chat.title.clone());
                    div()
                        .h(rems(LINE))
                        .w_full()
                        // Below the name of the profile.
                        .pl(rems(3.))
                        .pr_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(title.tooltip(title_tooltip(chat.title.clone())))
                        .child(
                            div().flex_none().text_xs().text_color(theme.muted).child(ago(chat.used_at, now)),
                        )
                });
                rows.collect::<Vec<_>>()
            }),
        );
        rows.track_scroll(&self.scroll).h(rems(height)).w_full()
    }

    /// What was counted, how far it is, or how it went.
    fn state(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let note = |text: String, is_error: bool| {
            let color = if is_error { theme.error } else { theme.muted };
            div().text_color(color).child(text).into_any_element()
        };
        let mut parts = Vec::new();
        if let Stage::Counted(count) = &self.stage {
            match count.total() {
                // Nobody knows, if some couldn't be looked at.
                0 if !count.problems.is_empty() => {}
                0 => parts.push(div().child("There is nothing to delete.").into_any_element()),
                _ => parts.push(self.groups(count, theme, cx).into_any_element()),
            }
            parts.extend(list(&count.kept).map(|kept| note(format!("These stay: {kept}."), false)));
            parts.extend(count.problems.iter().map(|problem| note(problem.text(), true)));
        }
        let report = self.report.iter().enumerate();
        parts.extend(report.map(|(index, (line, is_error))| match index {
            0 => div().child(line.clone()).into_any_element(),
            _ => note(line.clone(), *is_error),
        }));
        parts
    }

    fn buttons(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let row = div().flex().flex_wrap().items_center().gap_2();
        let button = |id: &'static str, label: SharedString| Button::new(id).small().label(label);
        let busy =
            |text: String| div().flex().items_center().gap_2().child(loader(12., theme.accent)).child(text);
        let stop = |label: &'static str, is_stopping: bool| {
            button("cleanup-stop", label.into())
                .outline()
                .disabled(is_stopping)
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        };
        match &self.stage {
            Stage::Counting(_) => row.child(busy("Looking for chats…".into())).child(stop("Cancel", false)),
            Stage::Deleting { done, total, is_stopping } => {
                let text = if *is_stopping {
                    "Stopping…".into()
                } else {
                    format!("Deleting {done} of {total}…")
                };
                row.child(busy(text)).child(stop("Stop", *is_stopping))
            }
            Stage::Counted(count) if count.total() > 0 => {
                let delete =
                    button("cleanup-delete", format!("Delete {}…", chats(count.total())).into()).danger();
                let cancel = button("cleanup-cancel", "Cancel".into()).outline();
                row.child(delete.on_click(cx.listener(|this, _, window, cx| this.ask(window, cx))))
                    .child(cancel.on_click(cx.listener(|this, _, _, cx| this.forget(cx))))
            }
            _ => {
                let find = button("cleanup-find", "Find chats".into()).outline();
                row.child(find.on_click(cx.listener(|this, _, _, cx| this.count(cx))))
            }
        }
    }
}

impl Render for Cleanup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_places(window, cx);
        let (Some(whats), Some(places)) = (&self.whats, &self.places) else { return div() };
        // A Hermes that can't do it gets no button for it.
        if self.offered.is_empty() && self.report.is_empty() && !self.is_deleting() {
            return div();
        }
        let theme = Theme::of(cx);
        let is_busy = matches!(self.stage, Stage::Counting(_) | Stage::Deleting { .. });
        let about = match self.what {
            What::Empty => "They never had a message. The list of chats doesn't show them.",
            What::Unused(_) => "Nothing was written in them for that long, by you or by Hermes.",
        };
        let whats = div().w(rems(16.)).max_w_full().child(Select::new(whats).small().disabled(is_busy));
        let places = (self.offered.len() > 1).then(|| {
            let select = Select::new(places).small().disabled(is_busy);
            let about = "Profiles that you hide in the list aren't among them.";
            choice("From", about, div().w(rems(16.)).max_w_full().child(select), theme)
        });
        let line = || div().border_b_1().border_color(theme.border);
        let state = self.state(theme, cx);
        let rows = card(theme)
            .flex()
            .flex_col()
            .gap_3()
            .child(choice("Which chats", about, whats, theme))
            .children(places)
            .child(line())
            .children(state)
            .child(self.buttons(theme, cx));
        div().flex().flex_col().gap_4().child(section("Clean up", Some(ABOUT), theme)).child(rows)
    }
}
