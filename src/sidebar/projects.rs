//! What is above the list of all chats: the pinned ones, and the projects with their chats.

use super::{Action, Origin, OriginWidths, ROW_HEIGHT, Sidebar, SidebarEvent, profile_item};
use crate::{
    ago::now,
    chat::{ChatKey, ChatRef},
    gateway::Gateway,
    projects::{Entry, Home, Project},
    store,
    theme::{BesideText, Theme, icon_slot, title_tooltip},
};
use futures::future::join_all;
use gpui::{
    AnyElement, Context, Div, IntoElement, SharedString, WeakEntity, Window, div, prelude::*, px,
    uniform_list,
};
use gpui_kit::component::{
    Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenu, PopupMenuItem},
};
use serde_json::json;
use std::{ops::Range, sync::Arc};

/// How many projects are listed until the user wants to see all. The ones that were used last come first.
const MAX_PROJECTS: usize = 5;

/// The most of the window's height that all this takes.
const MAX_HEIGHT: f32 = 0.5;

/// A project with its chats.
pub(super) struct Group {
    machine: SharedString,
    key: SharedString,
    name: SharedString,
    /// The folder, and the machine if there are several.
    about: SharedString,
    /// The profiles that are shown and have it.
    homes: Vec<Home>,
    /// The indices of its chats, the most recent first.
    chats: Vec<usize>,
}

/// A line above the list.
#[derive(Clone, Copy)]
pub(super) enum Line {
    Unsent(usize),
    Pins,
    Project(usize),
    Chat(usize),
    /// The project above has no chats.
    Nothing,
    /// Shows all projects, or only some again.
    More,
}

impl Sidebar {
    /// Reads the projects of a machine's profiles.
    pub fn read_projects(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        let profiles = self.profiles(id);
        let Some(gateway) = self.source(id).and_then(|source| source.gateway.clone()) else { return };
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            // After a failure, or from a Hermes that has no projects, a profile keeps what was known.
            let reading = profiles.into_iter().map(async |profile| {
                let mut answer = gateway.call("projects.list", json!({"profile": profile})).await.ok()?;
                let entries = serde_json::from_value::<Vec<Entry>>(answer["projects"].take()).ok()?;
                Some((profile, entries))
            });
            let new = join_all(reading).await.into_iter().flatten().collect();
            this.update(cx, |this, cx| {
                if this.source(&id).is_some_and(|source| source.projects.update(new)) {
                    this.find(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Takes over the connection to a machine, or that there is none.
    pub fn set_gateway(&mut self, id: &SharedString, gateway: Option<Arc<Gateway>>, cx: &mut Context<Self>) {
        if let Some(source) = self.source(id) {
            source.gateway = gateway.clone();
            self.ask_for_export(id, gateway, cx);
            self.connection_changed(id, cx);
            self.read_projects(id, cx);
        }
    }

    /// Sorts the chats into their projects.
    pub(super) fn group(&mut self) {
        let mut groups = Vec::new();
        for source in &self.sources {
            let mut chats = vec![Vec::new(); source.projects.all().len()];
            if chats.is_empty() {
                continue;
            }
            for (index, row) in self.rows.iter().enumerate() {
                if row.key.machine == source.id
                    && self.is_shown(&row.key)
                    && let Some(project) = source.projects.of(&row.key.profile, &row.location)
                {
                    chats[project].push(index);
                }
            }
            for (project, chats) in source.projects.all().iter().zip(chats) {
                let is_shown = |home: &&Home| {
                    self.hidden.is_empty()
                        || !self.hidden.contains(&(source.id.clone(), home.profile.clone()))
                };
                let homes: Vec<_> = project.homes.iter().filter(is_shown).cloned().collect();
                if homes.is_empty() {
                    continue;
                }
                let machine = (self.sources.len() > 1).then(|| source.name.to_string());
                let folder = homes.iter().find_map(|home| home.folder.as_ref()).map(|it| it.to_string());
                let about = [Some(project.name.to_string()), machine, folder].into_iter().flatten();
                groups.push(Group {
                    machine: source.id.clone(),
                    key: project.key.clone(),
                    name: project.name.clone(),
                    about: about.collect::<Vec<_>>().join("\n").into(),
                    homes,
                    chats,
                });
            }
        }
        // Rows are sorted already, so a smaller index is a more recent chat.
        groups.sort_by_cached_key(|group| {
            (group.chats.first().copied().unwrap_or(usize::MAX), group.name.to_lowercase())
        });
        self.groups = groups;
    }

    /// Lists what is above the chats.
    pub(super) fn arrange(&mut self) {
        self.lines.clear();
        if self.is_searching || self.archived.is_some() {
            return;
        }
        self.lines.extend((0..self.unsent.len()).map(Line::Unsent));
        if !self.pins.is_empty() {
            self.lines.push(Line::Pins);
            if !self.are_pins_closed {
                self.lines.extend(self.pins.iter().copied().map(Line::Chat));
            }
        }
        // The line that shows one more would take its place.
        let has_more = self.groups.len() > MAX_PROJECTS + 1;
        let count = if has_more && !self.shows_all_projects { MAX_PROJECTS } else { self.groups.len() };
        for (index, group) in self.groups.iter().enumerate().take(count) {
            self.lines.push(Line::Project(index));
            if self.open_projects.contains(&(group.machine.clone(), group.key.clone())) {
                match group.chats.is_empty() {
                    true => self.lines.push(Line::Nothing),
                    false => self.lines.extend(group.chats.iter().copied().map(Line::Chat)),
                }
            }
        }
        if has_more {
            self.lines.push(Line::More);
        }
    }

    /// The pinned chats and the projects, which stay above the list.
    pub(super) fn above(
        &self,
        widths: OriginWidths,
        window: &Window,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.lines.is_empty() {
            return None;
        }
        let height = ROW_HEIGHT.to_pixels(window.rem_size()) * self.lines.len() as f32;
        let height = height.min(window.viewport_size().height * MAX_HEIGHT);
        let lines = uniform_list(
            "above",
            self.lines.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let now = now();
                let line = |index: usize| -> AnyElement {
                    match this.lines.get(index) {
                        Some(Line::Unsent(place)) => match this.unsent.get(*place) {
                            Some(row) => this.row(index, row, widths, now, theme, cx).into_any_element(),
                            None => div().into_any_element(),
                        },
                        Some(Line::Pins) => this.pins_line(theme, cx).into_any_element(),
                        Some(Line::Project(index)) => match this.groups.get(*index) {
                            Some(group) => this.project_line(*index, group, theme, cx).into_any_element(),
                            None => div().into_any_element(),
                        },
                        Some(Line::Chat(index_of_row)) => match this.rows.get(*index_of_row) {
                            Some(row) => this.row(index, row, widths, now, theme, cx).into_any_element(),
                            None => div().into_any_element(),
                        },
                        Some(Line::Nothing) => {
                            let line = title(theme).child(icon_slot()).child("No chats yet");
                            div().h(ROW_HEIGHT).w_full().px_2().child(line).into_any_element()
                        }
                        Some(Line::More) => this.more_line(theme, cx).into_any_element(),
                        None => div().into_any_element(),
                    }
                };
                range.map(line).collect::<Vec<_>>()
            }),
        );
        let above = div().flex().flex_none().flex_col().pb_2().mb_2().border_b_1().border_color(theme.border);
        Some(above.child(lines.track_scroll(&self.above_scroll).h(height)))
    }

    fn pins_line(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let toggle = cx.listener(|this, _, _, cx| {
            this.are_pins_closed = !this.are_pins_closed;
            store::save_pins_closed(this.are_pins_closed);
            this.arrange();
            cx.notify();
        });
        let line = title(theme).id("pins-title").cursor_pointer().hover(|style| style.bg(theme.hover));
        let line = line.on_click(toggle).child(chevron(!self.are_pins_closed));
        div().h(ROW_HEIGHT).w_full().px_2().child(line.child("Pinned").child(self.pins.len().to_string()))
    }

    fn more_line(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let text = match self.shows_all_projects {
            true => "Show fewer projects".to_owned(),
            false => format!("Show all {} projects", self.groups.len()),
        };
        let line = title(theme).id("more-projects").cursor_pointer().hover(|style| style.bg(theme.hover));
        let line = line.on_click(cx.listener(|this, _, _, cx| {
            this.shows_all_projects = !this.shows_all_projects;
            this.arrange();
            cx.notify();
        }));
        div().h(ROW_HEIGHT).w_full().px_2().child(line.child(icon_slot()).child(text))
    }

    /// The name of a project, which opens and closes it, and the button for a new chat in it.
    fn project_line(
        &self,
        index: usize,
        group: &Group,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id: Origin = (group.machine.clone(), group.key.clone());
        let is_open = self.open_projects.contains(&id);
        let toggle = cx.listener(move |this, _, _, cx| {
            if !this.open_projects.remove(&id) {
                this.open_projects.insert(id.clone());
            }
            store::save_open_projects(this.open_projects.iter().cloned().collect());
            this.arrange();
            cx.notify();
        });
        let count = (!group.chats.is_empty()).then(|| group.chats.len().to_string());
        let name = div()
            .id("name")
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .on_click(toggle)
            .tooltip(title_tooltip(group.about.clone()))
            .child(chevron(is_open))
            .child(div().min_w_0().truncate().child(group.name.clone()))
            .children(count);
        let line = title(theme).id("project").hover(|style| style.bg(theme.hover)).pr_1();
        let add = div().flex_none().invisible().group_hover("project", |style| style.visible());
        let line = line.child(name).child(add.child(new_chat_button(group, cx)));
        div().id(("project", index)).group("project").h(ROW_HEIGHT).w_full().px_2().child(line)
    }

    /// The projects that a chat can be put into: their ids and names, and whether it is in them.
    fn destinations(&self, key: &ChatKey) -> Vec<(SharedString, SharedString, bool)> {
        let Some(source) = self.sources.iter().find(|source| source.id == key.machine) else {
            return Vec::new();
        };
        let row = self.known().find(|row| row.key == *key);
        let current = row.and_then(|row| source.projects.of(&key.profile, &row.location));
        let all = source.projects.all().iter().enumerate();
        let found = all.filter_map(|(index, project): (_, &Project)| {
            let home = project.homes.iter().find(|home| home.profile == key.profile)?;
            Some((home.id.clone(), home.name.clone(), current == Some(index)))
        });
        let mut found: Vec<_> = found.collect();
        found.sort_by_cached_key(|(_, name, _)| name.to_lowercase());
        found
    }
}

/// Adds the menu that puts a chat into a project, if its profile has any.
pub(super) fn add_move_menu(
    menu: PopupMenu,
    sidebar: &WeakEntity<Sidebar>,
    chat: &ChatRef,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let destinations = sidebar.read_with(cx, |this, _| this.destinations(&chat.key)).unwrap_or_default();
    if destinations.is_empty() {
        return menu;
    }
    let (sidebar, chat) = (sidebar.clone(), chat.clone());
    menu.submenu("Move to project", window, cx, move |menu, _, _| {
        let item = |label: SharedString, project: Option<SharedString>| {
            let (sidebar, chat) = (sidebar.clone(), chat.clone());
            PopupMenuItem::new(label).on_click(move |_, _, cx| {
                let action = Action::Move(project.clone());
                sidebar.update(cx, |this, cx| this.change(chat.clone(), action, cx)).ok();
            })
        };
        let mut menu = menu.max_h(px(420.)).scrollable(true);
        for (id, name, is_current) in &destinations {
            let item = item(name.clone(), Some(id.clone()));
            menu = menu.item(item.checked(*is_current).disabled(*is_current));
        }
        if destinations.iter().any(|(_, _, is_current)| *is_current) {
            menu = menu.separator().item(item("Remove from project".into(), None));
        }
        menu
    })
}

/// Starts a chat in a project, after a list of profiles if several have it.
fn new_chat_button(group: &Group, cx: &mut Context<Sidebar>) -> AnyElement {
    // An open menu stays with its id, and must not go to the project that moves here.
    let id = SharedString::from(format!("new-in-{}-{}", group.machine, group.key));
    let button = Button::new(id).ghost().xsmall().icon(IconName::Plus);
    let button = button.tooltip(format!("New chat in {}", group.name));
    let start = {
        let (this, machine) = (cx.weak_entity(), group.machine.clone());
        move |home: &Home, cx: &mut gpui::App| {
            let event = SidebarEvent::New(machine.clone(), home.profile.clone(), Some(home.clone()));
            this.update(cx, |_, cx| cx.emit(event)).ok();
        }
    };
    if let [home] = &group.homes[..] {
        let home = home.clone();
        return button.on_click(move |_, _, cx| start(&home, cx)).into_any_element();
    }
    let homes = group.homes.clone();
    let menu = button.dropdown_menu(move |menu, _, _| {
        homes.iter().fold(menu.label("New chat with"), |menu, home| {
            let item = profile_item(home.profile.clone());
            let (start, home) = (start.clone(), home.clone());
            menu.item(item.on_click(move |_, _, cx| start(&home, cx)))
        })
    });
    menu.into_any_element()
}

/// The line of something that opens and closes.
fn title(theme: Theme) -> Div {
    let title = div().flex().size_full().items_center().gap_2().px_2().rounded_md();
    title.text_xs().text_color(theme.muted)
}

fn chevron(is_open: bool) -> BesideText {
    let icon = if is_open { IconName::ChevronDown } else { IconName::ChevronRight };
    icon_slot().child(Icon::new(icon).xsmall())
}
