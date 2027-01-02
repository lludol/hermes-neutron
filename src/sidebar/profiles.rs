//! Which profiles the list shows.

use super::{Sidebar, Source};
use crate::{
    chat::ChatKey,
    ids::ProfileId,
    store,
    theme::{Theme, beside_text, filter_icon, icon_slot, profile_dot, profile_hue},
};
use gpui::{
    AnyElement, Context, ElementId, IntoElement, ScrollStrategy, SharedString, div, prelude::*, px, rems,
};
use gpui_kit::component::{
    Icon, IconName, Selectable, Sizable,
    button::{Button, ButtonVariants},
    popover::Popover,
};

/// A machine and a profile of it.
pub(super) type Origin = (SharedString, ProfileId);

impl Sidebar {
    pub(super) fn is_shown(&self, key: &ChatKey) -> bool {
        // Most users hide nothing, and there can be many chats.
        self.hidden.is_empty() || !self.hidden.contains(&(key.machine.clone(), key.profile.clone()))
    }

    pub fn shows_profile(&self, machine: &SharedString, profile: &ProfileId) -> bool {
        !self.hidden.contains(&(machine.clone(), profile.clone()))
    }

    /// The profiles of a machine that are hidden, also those that don't exist any more.
    pub fn hidden_profiles(&self, machine: &SharedString) -> Vec<ProfileId> {
        let hidden = self.hidden.iter().filter(|(it, _)| it == machine);
        let mut hidden: Vec<_> = hidden.map(|(_, profile)| profile.clone()).collect();
        hidden.sort();
        hidden
    }

    /// All profiles of all machines.
    fn all_origins(&self) -> Vec<Origin> {
        let of_source = |source: &Source| {
            let profiles = self.profiles_of(source).into_iter();
            profiles.map(|profile| (source.id.clone(), profile)).collect::<Vec<_>>()
        };
        self.sources.iter().flat_map(of_source).collect()
    }

    pub fn hides_profiles(&self) -> bool {
        !self.hidden.is_empty() && self.all_origins().iter().any(|origin| self.hidden.contains(origin))
    }

    fn show_profiles(&mut self, change: impl FnOnce(&mut Self), cx: &mut Context<Self>) {
        change(self);
        store::save_hidden_profiles(self.hidden.iter().cloned().collect());
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.find(cx);
        self.search_messages(cx);
    }

    /// The button that opens the list of profiles, if there is more than one.
    pub(super) fn profiles_button(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Popover> {
        let origins = self.all_origins();
        if origins.len() < 2 {
            return None;
        }
        let count = origins.iter().filter(|origin| !self.hidden.contains(*origin)).count();
        let has_hidden = count < origins.len();
        let tooltip = match has_hidden {
            true => format!("Shows {count} of {} profiles", origins.len()),
            false => "Choose profiles".into(),
        };
        let button = Button::new("profiles").ghost().small().icon(filter_icon());
        let button = button.selected(has_hidden).tooltip(tooltip);
        let machines: Vec<_> = self.sources.iter().map(|it| (it.id.clone(), it.name.clone())).collect();
        let hidden = self.hidden.clone();
        let this = cx.weak_entity();
        let content = move |_: &mut _, _: &mut _, _: &mut Context<_>| {
            let row = |(index, origin): (usize, &Origin)| -> AnyElement {
                let is_shown = !hidden.contains(origin);
                // An empty list would help nobody.
                let is_last = is_shown && count == 1;
                let group = SharedString::from(format!("profile-{index}"));
                let only = Button::new("only").ghost().xsmall().label("Only").on_click({
                    let (this, origin, origins) = (this.clone(), origin.clone(), origins.clone());
                    move |_, _, cx| {
                        let others = origins.iter().filter(|it| **it != origin).cloned().collect();
                        this.update(cx, |this, cx| this.show_profiles(|this| this.hidden = others, cx)).ok();
                    }
                });
                let check = Icon::new(IconName::Check).xsmall();
                let name = div()
                    .id("name")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .gap_2()
                    .child(icon_slot().when(is_shown, |slot| slot.child(check)))
                    .child(beside_text().child(profile_dot(theme.tag(profile_hue(&origin.1)))))
                    .child(div().truncate().child(origin.1.text()))
                    .when(!is_shown, |name| name.text_color(theme.muted))
                    .when(!is_last, |name| {
                        let (this, origin) = (this.clone(), origin.clone());
                        name.cursor_pointer().on_click(move |_, _, cx| {
                            let toggle = |this: &mut Self| {
                                if !this.hidden.remove(&origin) {
                                    this.hidden.insert(origin.clone());
                                }
                            };
                            this.update(cx, |this, cx| this.show_profiles(toggle, cx)).ok();
                        })
                    });
                let only = div()
                    .flex_none()
                    .invisible()
                    .group_hover(group.clone(), |style| style.visible())
                    .child(only);
                div()
                    .id(ElementId::Name(group.clone()))
                    .group(group)
                    .flex()
                    .items_center()
                    .h(rems(2.))
                    .pl_1()
                    .pr_1()
                    .rounded_md()
                    .hover(|style| style.bg(theme.hover))
                    .child(name)
                    .when(!is_last, |row| row.child(only))
                    .into_any_element()
            };
            let mut rows = Vec::new();
            for (machine, name) in &machines {
                if machines.len() > 1 {
                    let name = div().truncate().child(name.clone());
                    rows.push(
                        div().px_2().pt_1().text_xs().text_color(theme.muted).child(name).into_any_element(),
                    );
                }
                rows.extend(origins.iter().enumerate().filter(|(_, it)| it.0 == *machine).map(row));
            }
            let all = Button::new("all-profiles").ghost().small().label("Show all").on_click({
                let this = this.clone();
                move |_, _, cx| {
                    this.update(cx, |this, cx| this.show_profiles(|this| this.hidden.clear(), cx)).ok();
                }
            });
            let list = div().id("list").flex().flex_col().max_h(px(420.)).overflow_y_scroll().children(rows);
            div()
                .w(rems(15.))
                .text_sm()
                .text_color(theme.text)
                .child(list)
                .when(has_hidden, |it| it.child(div().flex().pt_1().child(all)))
        };
        Some(Popover::new("profiles-list").trigger(button).p_1().content(content))
    }
}
