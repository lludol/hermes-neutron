# The list of chats

Read this before you change the list of chats, its menus, projects, or what counts as read.

- Above the line are the pinned chats and the projects, and below it all other chats, the most recent first. A chat of a project is in both places, so that nothing that happens hides in a closed project.
- What opens and closes is a line like `pins_line`. It takes one line when it is closed, and buttons in it only show under the pointer.
- The permanent chat of an agent is never in the list, but is read and unread by the rules here: [agents.md](agents.md).
- What a profile has is hidden with it everywhere: ask `is_shown` before you list something new. Only a message that wasn't sent is always listed.
- A chat has one menu, `add_chat_menu`, for its row, its tab and the button beside the tabs. Only a right-click also has `add_read_item`, which marks it as read or unread. A group has `add_group_menu` in the same places, with the same words.
- Moving a chat to a project doesn't change the folder that Hermes works in.
- What Hermes is told about reading is decided in `src/sidebar/reads.rs` only: once for each change, and never for a chat that the user didn't look at. It fails without a message, unless the user marked the chat.
- A chat only counts as read, here and for Hermes, while its newest messages are on the screen in a window in use, with nothing in front of them, and only up to what was there: `Workspace::look`. If the app isn't sure, the chat stays unread, since a dot too many costs a look, and one too few loses an answer. Before Hermes is told, `Client::mark_read` asks whether the chat has news.
- A chat that is marked as unread stays so until the user opens it again or writes in it, also if it is in view.
- If the last turn of a chat failed, its row says “Limit” or “Failed” in `warning` in place of the time, and its dot has that color too. Only the chats that the app follows can say so, since the lists of Hermes don't.
