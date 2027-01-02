//! What the user can do with a chat. Its row in the list, its tab and the button beside the tabs have the same
//! menu.

use super::{Action, Row, Sidebar, SidebarEvent, ask_for_name, export, projects};
use crate::{
    agents::AgentKey,
    chat::{ChatKey, ChatRef, Status},
};
use gpui::{ClipboardItem, Context, WeakEntity, Window};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};

/// What the list knows of a chat when its menu opens.
#[derive(Default)]
struct Known {
    is_archived: bool,
    /// Nothing if the chat is too old to be in the list.
    is_pinned: Option<bool>,
    /// Whether the title is a name, and not the start of the first message.
    is_named: bool,
    /// Hermes changes it now.
    is_leaving: bool,
}

impl Known {
    /// Looks for a chat in the lists. If there are archived chats, the hits are archived too.
    fn of(key: &ChatKey, rows: &[Row], archived: Option<&[Row]>, hits: &[Row], is_leaving: bool) -> Self {
        let is_it = |row: &&Row| row.key == *key;
        // `rows` still has a chat that was archived elsewhere, until it is read again.
        let in_archive = archived.and_then(|archived| archived.iter().chain(hits).find(is_it));
        let row = in_archive.or_else(|| rows.iter().chain(hits).find(is_it));
        Self {
            is_archived: in_archive.is_some(),
            is_pinned: row.map(|row| row.is_pinned),
            is_named: row.is_none_or(|row| row.is_named),
            is_leaving,
        }
    }
}

/// Adds what the user can do with a chat, where `status` is what Hermes does in it.
pub fn add_chat_menu(
    menu: PopupMenu,
    sidebar: &WeakEntity<Sidebar>,
    chat: &ChatRef,
    status: Status,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Ok(known) = sidebar.read_with(cx, |this, _| this.known_of(&chat.key)) else { return menu };
    let is_leaving = known.is_leaving;
    let change = |label: &'static str, action: Action| {
        let (sidebar, chat) = (sidebar.clone(), chat.clone());
        PopupMenuItem::new(label)
            .on_click(move |_, _, cx| {
                sidebar.update(cx, |this, cx| this.change(chat.clone(), action.clone(), cx)).ok();
            })
            .disabled(is_leaving)
    };
    // The workspace knows the open chats, and asks first if something would be lost.
    let remove = |label: &'static str, is_deleted: bool| {
        let (sidebar, chat) = (sidebar.clone(), chat.clone());
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            let event = SidebarEvent::Remove { chat: chat.clone(), is_deleted };
            sidebar.update(cx, |_, cx| cx.emit(event)).ok();
        })
    };
    let rename = PopupMenuItem::new("Rename…").disabled(is_leaving).on_click({
        let (sidebar, chat) = (sidebar.clone(), chat.clone());
        let name = if known.is_named { chat.title.clone() } else { Default::default() };
        move |_, window, cx| ask_for_name(sidebar.clone(), chat.clone(), name.clone(), window, cx)
    });
    let menu = add_today_item(menu, sidebar, &chat.key, cx);
    let menu = match (known.is_archived, known.is_pinned) {
        (true, _) => menu,
        (false, is_pinned) => {
            let menu = match is_pinned {
                Some(true) => menu.item(change("Unpin", Action::Pin(false))),
                Some(false) => menu.item(change("Pin", Action::Pin(true))),
                None => menu,
            };
            projects::add_move_menu(menu, sidebar, chat, window, cx)
        }
    };
    let archive = match known.is_archived {
        true => change("Restore", Action::Restore),
        false => remove("Archive", false).disabled(is_leaving),
    };
    // Hermes doesn't delete a chat that it works in.
    let delete = remove("Delete…", true).danger().disabled(is_leaving || status > Status::Running);
    let menu = export::add_item(menu.item(rename), sidebar, chat, is_leaving, cx);
    add_copy_id(menu, &chat.key).item(archive).item(delete)
}

/// Adds what the user can do with the one chat of an agent, which can't be renamed, moved or deleted, and is archived
/// only by starting over.
pub fn add_copies(
    menu: PopupMenu,
    sidebar: &WeakEntity<Sidebar>,
    chat: &ChatRef,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    add_copy_id(export::add_item(menu, sidebar, chat, false, cx), &chat.key)
}

/// Adds a way to put the one chat of an agent into the archive, so that the next message makes a new one. There is
/// nothing to add without such a chat, or without a connection.
pub fn add_start_over_item(
    menu: PopupMenu,
    sidebar: &WeakEntity<Sidebar>,
    agent: &AgentKey,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Ok(Some(is_starting)) = sidebar.read_with(cx, |this, _| this.can_start_over(agent)) else {
        return menu;
    };
    let (sidebar, agent) = (sidebar.clone(), agent.clone());
    menu.item(PopupMenuItem::new("Start over…").disabled(is_starting).on_click(move |_, _, cx| {
        sidebar.update(cx, |_, cx| cx.emit(SidebarEvent::StartOver(agent.clone()))).ok();
    }))
}

/// Adds a way to see the tasks that a chat has handed out. There are none without a kanban board.
pub fn add_today_item(
    menu: PopupMenu,
    sidebar: &WeakEntity<Sidebar>,
    chat: &ChatKey,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let has_board = sidebar.read_with(cx, |this, _| this.boards.contains(&chat.machine)).unwrap_or_default();
    if chat.is_new() || !has_board {
        return menu;
    }
    let (sidebar, chat) = (sidebar.clone(), chat.clone());
    menu.item(PopupMenuItem::new("Open Today").on_click(move |_, _, cx| {
        sidebar.update(cx, |_, cx| cx.emit(SidebarEvent::Today(chat.clone()))).ok();
    }))
}

/// The same for the one chat of an agent, if it has one.
pub fn add_today_item_of(
    menu: PopupMenu,
    sidebar: &WeakEntity<Sidebar>,
    agent: &AgentKey,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    match sidebar.read_with(cx, |this, _| this.chat_of(agent)) {
        Ok(Some(chat)) => add_today_item(menu, sidebar, &chat, cx),
        _ => menu,
    }
}

/// Adds a way to copy the id that Hermes gives a chat. A new chat has none yet.
pub fn add_copy_id(menu: PopupMenu, key: &ChatKey) -> PopupMenu {
    if key.is_new() {
        return menu;
    }
    let id = key.id.to_string();
    menu.item(PopupMenuItem::new("Copy chat ID").on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(id.clone()));
    }))
}

/// Adds a way to mark a chat as unread, or as read if it is unread. It is only in the menus of a right-click. Nothing
/// is added where that isn't possible: in the archive, for a new chat, and with an older Hermes.
pub fn add_read_item(
    menu: PopupMenu,
    sidebar: &WeakEntity<Sidebar>,
    chat: &ChatRef,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let state = sidebar.read_with(cx, |this, _| {
        let is_unread = this.can_mark(&chat.key).filter(|_| !this.known_of(&chat.key).is_archived)?;
        Some((is_unread, this.is_marking(&chat.key)))
    });
    let Ok(Some((is_unread, is_marking))) = state else { return menu };
    let label = if is_unread { "Mark as read" } else { "Mark as unread" };
    let (sidebar, chat) = (sidebar.clone(), chat.clone());
    let item = PopupMenuItem::new(label).disabled(is_marking).on_click(move |_, _, cx| {
        sidebar.update(cx, |this, cx| this.mark_chat(chat.clone(), !is_unread, cx)).ok();
    });
    menu.item(item)
}

impl Sidebar {
    fn known_of(&self, key: &ChatKey) -> Known {
        Known::of(key, &self.rows, self.archived.as_deref(), &self.hits, self.leaving.contains(key))
    }

    pub fn archive(&mut self, chat: ChatRef, cx: &mut Context<Self>) {
        self.change(chat, Action::Archive, cx);
    }

    pub fn delete(&mut self, chat: ChatRef, cx: &mut Context<Self>) {
        self.change(chat, Action::Delete, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Chat;

    fn row(id: &str) -> Row {
        let chat: Chat = serde_json::from_value(serde_json::json!({ "id": id, "profile": "work" })).unwrap();
        Row::new(&"home".into(), &chat)
    }

    #[test]
    fn what_the_archive_shows_is_archived() {
        let (rows, archived, hits) = ([row("open"), row("both")], [row("both"), row("old")], [row("hit")]);
        let is_archived = |id: &str, archived: Option<&[Row]>| {
            Known::of(&row(id).key, &rows, archived, &hits, false).is_archived
        };
        // Another client archived "both", and the list of the other chats still has it.
        let ids = ["open", "both", "old", "hit", "unknown"];
        assert_eq!(ids.map(|id| is_archived(id, Some(&archived))), [false, true, true, true, false]);
        // Without the archive, the hits are chats like the others.
        assert_eq!(ids.map(|id| is_archived(id, None)), [false; 5]);
    }
}
