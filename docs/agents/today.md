# The tab Today

Read this before you change the tab “Today”. What it shows of one task is drawn by the code of the chat: [messages.md](messages.md). How the boards are read is in [board.md](board.md), and where the tab opens in [usage.md](usage.md).

- It stands beside the chat with an agent that hands out tasks, and says what needs the user, what runs and what got done. So it is calm: one column, and nothing moves but the loaders. Don't make a board of it. What is missing here is on the page “Kanban”.
- Nothing depends on how somebody uses Hermes: no name of an agent, no habit in the texts of tasks, and no keys in their metadata that Hermes doesn't define.

## The chat it belongs to

- There is one for each chat at most, and each is opened from the menu of its chat, if the Hermes of that chat has a board. It has no icon in the rail and no full width.
- A chat gets a new id when it is compressed or goes on. `OfChat` in `src/today/chat.rs` has all ids that are known, and a task belongs to the chat if its `session_id` is any of them. They come from the chat list, and once after each connection from Hermes (`Client::lineage`), which is asked with the first id, and with the others only if it doesn't have that one any more.
- Its chat is gone if Hermes says so for all of its ids, or if the user deletes it or starts over. Then the tab stays, shows the tasks of all chats, and says why in one line. “Not Found” of a Hermes that doesn't know the question, or any other failure, says nothing about the chat. An archived chat isn't gone.
- “This chat / All” is saved with the tab in `layout-today.json`, as in [groups.md](groups.md). What is unfolded is only in memory.

## The sections

- `Known` in `src/board/known.rs` gives each task exactly one section, and `sections` in `src/today/rows.rs` makes the boxes and lines of them. Both know nothing of the UI, and a test with random boards looks that no blocked task is ever missing. Keep it that way.
- “Needs you” has all tasks that are blocked, of all chats, agents, boards and machines, also those of hidden profiles. It is never filtered, folded or cut, since nothing blocked goes on by itself.
- If a task is blocked for the same kind of reason again, Hermes puts it into triage, beside the new ideas (`_route_block` in `hermes_cli/kanban_db.py`, 1.1.2 and 1.1.3). `is_blocked` in `src/kanban.rs` is the one place that tells them apart, for the details and the answer too: such a task has a `block_kind`, or a count in `block_recurrences`. The small cards don't have the count, so without a kind the task is asked about, and it counts as blocked if there is no answer. The columns of the page “Kanban” go by the state alone.
- The reason is the one of the last event that stopped the task. If Hermes stopped it after failures, it is `last_failure_error`, and the kind of an earlier block isn't shown.
- “Working” shows since when the run goes on, or no time. `last_heartbeat_at` is never used for it.
- “Waiting” also has each state that the app doesn't know, with its own word. What a task waits for is there only if Hermes says it.
- “Done today” goes by `completed_at`, by the day of this computer (`ago::today`), which has 23 or 25 hours when the clocks change. The tab looks at the clock every 30 seconds, and right after midnight.

## What is asked

- The small cards leave out the chat of a task and when it was done. So the first read of a board for this tab has whole cards, and each later one the small ones. Hermes can neither filter the board nor choose the fields, so there is no simpler way.
- After that, the details are asked for one task at a time, and only if something is missing that is in view: the reason of a block, once for each; a new or newly done task; what a waiting task waits for, only while “Waiting” is unfolded; and the whole result if its card was cut before an address. If more than 8 tasks are new, whole cards come once more instead (`MANY`).
- `completed_at` changes if a task is opened again. That is seen by its state, by the socket, or by the order of Hermes, which has the newest first.
- A question without an answer is asked again after a pause. Until then, the task is shown with what is known.

## The boxes and lines

- A page never takes the cursor by itself: the field of an answer gets it only after a click on “Answer”.
- What the user reads or types stays in its place. If a box above the one in use goes, a gap of its height stays until the cursor leaves: `with_gaps` in `src/today/rows.rs`. A box that was answered stays for some seconds with what became of it, and counts until then: `with_kept`.
- The answer is the `TaskAnswer` of the task, see [messages.md](messages.md), “The chat of a worker”. Its words are the same in all places.
- A category (`tenant`) is a badge beside the title, in a color made of its name by the function for profiles. Two names can get nearly the same color. An agent is only a word in its color. A category is shown only here and in the details that are opened here.
- Texts of agents have no signs of Markdown, and a dot stands between the items of a list: `src/today/text.rs`.
- The arrow opens the first address of a result, only `https` and `http`, and its tooltip shows the whole address: `src/kanban/facts.rs`. An address that Hermes cut off is never opened.
