# Cleaning up chats

Read this before you change how many chats are deleted at once.

- Exactly what the question counted is deleted, less what changed since. So each chat goes by itself with `DELETE /api/sessions/{id}`, in the version that was just looked at, and with `keep_pinned`: `delete` in `src/cleanup/check.rs`. Never use `/api/sessions/empty` or `/api/sessions/prune`, which delete whatever matches at that moment, nor `/api/sessions/bulk-delete`, which also takes pinned and archived chats.
- `fits` decides which chats are meant, and it does so for the list and once more right before the deletion. An older Hermes ignores a filter that it doesn't know, so the answer to a filter alone is never enough. What isn't sure stays.
- A chat can go on under a new id, after `/new` or when it is shortened. Hermes still describes the old id by itself, with the old time of its last use, but deletes both. Only the end of the old one changes, so a chat whose `ended_at` or `end_reason` isn't as it was counted stays.
- A chat is empty only if nothing says that it ever had a message, and if its export has none either. Messages that were taken back are counted nowhere, and are only there.
- What this app knows is in `Workspace::keeps`: open, a draft or an unsent message, Hermes at work, and unread. It is asked when the chats are counted, before the question, and before each chat, with all ids that the chat ever had.
- Pinned and archived chats, those of groups, results of routines, and profiles that are hidden in the list stay.
- Hermes says how old a chat is by the clock of its machine, so “unused” is measured by that clock too: `Client::clean_up_clock`. The same request finds out whether Hermes can do all this. A machine that can't isn't offered, and without any there is no clean-up on the page.
- A deletion is sent once. After an answer that isn't clear, the app only asks whether the chat is still there. If it is gone, it goes on. If not, or if nobody knows, that machine is done.
- It goes on if the settings are closed. If something stayed then, the list says so.
