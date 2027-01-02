//! The icons at the left of the window, which choose what is next to them.

use super::Workspace;
use crate::{
    sidebar::ROW_HEIGHT,
    theme::{
        RAIL_WIDTH, Theme, chats_icon, groups_icon, kanban_icon, routines_icon, subagent_icon, usage_icon,
    },
    tiles::PageKind,
};
use gpui::{App, Context, Div, SharedString, Stateful, Window, div, prelude::*, px, rems};
use gpui_kit::component::{Icon, IconName, WindowExt, tooltip::Tooltip};

/// What can be in the place of the list. A new one needs an icon here, its view in `Workspace::list`, and a
/// place in `Workspace::sections`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Section {
    Agents,
    Chats,
    Groups,
    Inbox,
    Routines,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Self::Agents => "Agents",
            Self::Chats => "Chats",
            Self::Groups => "Groups",
            Self::Inbox => "Inbox",
            Self::Routines => "Routines",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Agents => subagent_icon(),
            Self::Chats => chats_icon(),
            Self::Groups => groups_icon(),
            Self::Inbox => Icon::new(IconName::Inbox),
            Self::Routines => routines_icon(),
        }
    }
}

/// The section whose list is there. The settings have its place too, and so has a tile with the full width.
fn listed(section: Section, is_covered: bool) -> Option<Section> {
    (!is_covered).then_some(section)
}

/// How much is unread in each section.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Unread {
    /// There is none if no Hermes knows permanent chats of agents.
    agents: Option<usize>,
    chats: usize,
    /// There is none if no Hermes knows groups.
    groups: Option<usize>,
    /// There is none if no Hermes has an inbox.
    inbox: Option<usize>,
    /// Whether any Hermes has routines. What they bring is counted in the inbox.
    has_routines: bool,
    /// Whether any Hermes counts its usage. Nothing in it is unread.
    has_usage: bool,
    /// The same for a kanban board.
    has_kanban: bool,
}

impl Workspace {
    /// The sections that there are now, with what is unread in them.
    fn sections(&self) -> Vec<(Section, usize)> {
        let agents = self.unread.agents.map(|count| (Section::Agents, count));
        let groups = self.unread.groups.map(|count| (Section::Groups, count));
        let inbox = self.unread.inbox.map(|count| (Section::Inbox, count));
        let routines = self.unread.has_routines.then_some((Section::Routines, 0));
        [agents, Some((Section::Chats, self.unread.chats)), groups, inbox, routines]
            .into_iter()
            .flatten()
            .collect()
    }

    /// Takes over what is unread.
    pub(super) fn count(&mut self, cx: &mut Context<Self>) {
        self.update_pins(cx);
        let agents = self.agents.read(cx);
        let has_agents = agents.is_available(self.section == Section::Agents);
        let inbox = self.inbox.read(cx);
        let has_inbox = inbox.is_available(self.section == Section::Inbox);
        let groups = self.groups.read(cx);
        let has_groups = groups.is_available(self.section == Section::Groups);
        let unread = Unread {
            agents: has_agents.then(|| agents.unread()),
            chats: self.sidebar.read(cx).missed(),
            groups: has_groups.then(|| groups.unread()),
            inbox: has_inbox.then(|| inbox.unread()),
            has_routines: self.routines.read(cx).is_available(self.section == Section::Routines),
            has_usage: self.usage.read(cx).is_available(self.is_page_open(PageKind::Usage, cx)),
            has_kanban: self.kanban.read(cx).is_available(self.is_page_open(PageKind::Kanban, cx)),
        };
        if let Some(settings) = &self.settings {
            // The switch for notifications is only there with an inbox.
            let has_inbox = self.inbox.read(cx).is_available(false);
            settings.update(cx, |settings, cx| settings.set_has_inbox(has_inbox, cx));
        }
        if self.unread != unread {
            self.unread = unread;
            cx.notify();
        }
        if !self.sections().iter().any(|(section, _)| *section == self.section) {
            self.section = Section::Chats;
            self.update_list(cx);
            cx.notify();
        }
    }

    /// Whether the settings are in front of the list and the tiles, or one tile in front of all else.
    pub(super) fn is_covered(&self, cx: &App) -> bool {
        self.settings.is_some() || self.tiles.read(cx).is_full()
    }

    pub(super) fn show_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        // The first machine has to be added before anything else.
        if !self.hosts.is_empty() {
            self.close_settings(cx);
            self.tiles.update(cx, |tiles, cx| tiles.leave_full(cx));
        }
        // The section that the user left may be gone.
        self.count(cx);
        self.update_list(cx);
        cx.notify();
    }

    /// Does what the user chose to leave the settings or the full width. If that brought the tabs back, the shown one gets
    /// the cursor, as when the user changes tabs. Only for what the user does with that aim: settings that go for
    /// another reason must not give the cursor to a shell.
    pub(super) fn leave_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        leave: impl FnOnce(&mut Self, &mut Context<Self>),
    ) {
        let was_covered = self.is_covered(cx);
        leave(self, cx);
        if was_covered && self.settings.is_none() && !window.has_active_dialog(cx) {
            self.tiles.update(cx, |tiles, cx| tiles.focus_shown(window, cx));
        }
    }

    pub(super) fn listed(&self, cx: &App) -> Option<Section> {
        listed(self.section, self.is_covered(cx))
    }

    /// Tells the routines and the agents whether their list is there, and the kanban board and the usage whether they are
    /// in view, since they only ask for what the user can see.
    pub(super) fn update_list(&self, cx: &mut Context<Self>) {
        let is_in_view = self.listed(cx) == Some(Section::Routines);
        self.routines.update(cx, |routines, cx| routines.set_in_view(is_in_view, cx));
        let is_listed = self.is_listing_agents(cx);
        self.agents.update(cx, |agents, _| agents.set_listed(is_listed));
        self.update_pages(cx);
    }

    pub(super) fn rail(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let (is_in_settings, is_covered) = (self.settings.is_some(), self.is_covered(cx));
        let sections = self.sections().into_iter().map(|(section, count)| {
            let is_active = self.section == section && !is_covered;
            item(section.label(), section.icon(), count, is_active, theme).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.leave_page(window, cx, |this, cx| this.show_section(section, cx));
                },
            ))
        });
        let sections: Vec<_> = sections.collect();
        // They are tabs, and no lists.
        let pages = [
            (PageKind::Kanban, kanban_icon(), self.unread.has_kanban),
            (PageKind::Usage, usage_icon(), self.unread.has_usage),
        ];
        let pages = pages.into_iter().filter(|(.., is_there)| *is_there).map(|(page, icon, _)| {
            item(page.title(), icon, 0, false, theme)
                .children(self.is_page_open(page, cx).then(|| open_mark(theme)))
                .on_click(cx.listener(move |this, _, window, cx| this.click_page(page, window, cx)))
        });
        let pages: Vec<_> = pages.collect();
        let settings = Icon::new(IconName::Settings);
        let settings = item("Settings", settings, 0, is_in_settings, theme).on_click(cx.listener(
            |this, _, window, cx| match this.settings {
                Some(_) => this.leave_page(window, cx, Self::close_settings),
                None => this.open_settings(window, cx),
            },
        ));
        div()
            .flex()
            .flex_none()
            .flex_col()
            .items_center()
            // There is space for the counts, which stand out above the icons.
            .gap_3()
            .w(RAIL_WIDTH)
            .h_full()
            .py_3()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.panel)
            .children(self.pinned_agents(theme, cx))
            .children(sections)
            .children(pages)
            .child(div().flex_1())
            .child(settings)
    }
}

/// The line below an icon whose tab is open. The list that is shown has a color behind its icon instead.
fn open_mark(theme: Theme) -> Div {
    let line = div().w(rems(1.125)).h(px(2.)).bg(theme.accent);
    div().absolute().bottom_0().left_0().right_0().flex().justify_center().child(line)
}

fn item(label: &'static str, icon: Icon, count: usize, is_active: bool, theme: Theme) -> Stateful<Div> {
    let badge = short(count).map(|count| {
        div()
            .absolute()
            // Above the icon and not on it, since three signs are wider than the icon.
            .top(rems(-0.5))
            .right_0()
            .min_w(rems(1.))
            .px(rems(0.1875))
            .rounded_sm()
            .text_xs()
            .line_height(rems(1.))
            .text_center()
            .bg(theme.success)
            .text_color(theme.background)
            .child(count)
    });
    div()
        .id(label)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(ROW_HEIGHT)
        .rounded_md()
        .cursor_pointer()
        .map(|item| match is_active {
            true => item.bg(theme.accent.opacity(0.14)),
            false => item.text_color(theme.muted).hover(|style| style.bg(theme.hover)),
        })
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .child(icon.size(rems(1.125)))
        .children(badge)
}

/// A count for a small place.
fn short(count: usize) -> Option<SharedString> {
    match count {
        0 => None,
        1..100 => Some(count.to_string().into()),
        _ => Some("99+".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{Section, listed, short};

    #[test]
    fn what_covers_the_tiles_covers_the_list() {
        assert_eq!(listed(Section::Inbox, false), Some(Section::Inbox));
        assert_eq!(listed(Section::Inbox, true), None);
    }

    #[test]
    fn counts_stay_short() {
        assert_eq!(short(0), None);
        assert_eq!([1, 99, 100, 5000].map(|count| short(count).unwrap()), ["1", "99", "99+", "99+"]);
    }
}
