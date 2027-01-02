# The kanban board

Read this before you change the tab “Kanban”, or how the boards are read, which the tab “Today” shares: [today.md](today.md). What it shows of one task is drawn by the code of the chat: [messages.md](messages.md).

- One thing here changes a task: the answer to one that is blocked, in its panel. It is the same field as in a chat, with the same code, and its rules are in [messages.md](messages.md), “The chat of a worker”. Apart from that, the board only shows, and sends nothing but questions.
- It is a tab, as the usage is: [usage.md](usage.md) has the rules for both. Its icon is in the rail if a connected Hermes has the plugin, or while its tab is open, and has neither a number nor a dot. An open tab stays when the plugin is turned off or while no Hermes with it is connected, and says so in one sentence: `instead` in `src/board/machine.rs`. That there is no board is said only if all machines are known.
- “Open chat” in the details never puts the chat in front of the board if there is another tile, or space for one: `take_from_behind` in `src/tiles/pages.rs`.

## What is asked, and when

- Nothing is asked while the board isn't in view: behind another tab, behind one with the full width, or behind the settings. The one exception is whether Hermes has boards at all, for the icon: once after connecting, and after no answer again, each time after a longer pause. What it shows is read when it comes into view. The choices, the open task and the place in the list stay until then.
- While it is in view, the socket `/events` says that something changed, and then the board and the open task are read again, at most every 2 seconds (`PACE`). What it says is never used for a card, only its cursor: the board is the one truth.
- If there is no socket, the board is read every 15 seconds (`PAUSE`), but only in a window in use. This is an exception to “Hermes is asked when it says that something changed”. A lost socket is tried again after longer and longer pauses.
- The ticket of the socket is for the plugin, and works once: `Client::kanban_ticket`. It goes into the header `Sec-WebSocket-Protocol`, and never into the address, a log or an error.
- A 403 or 404 for the boards means that this Hermes has none. Any other failure is a line above the tasks, which stay.
- The tabs “Today” in view read the boards too: `src/board/viewers.rs`. All of them and the page share one socket and one read for each board. They show all boards of a machine, and the page one, so each other board has a `Machine` of its own as long as such a tab is in view. Nothing of it changes what the page asks or shows, and if no such tab is open, nothing more is asked than before.
- Hermes doesn't say when there is a new board. So with a tab “Today” in view, the list of the boards is asked for again with the next read, if it is older than 5 minutes.
- `src/board/machine.rs` decides all of this for one machine and asks nothing itself, so it has tests. `src/board.rs` asks, and `src/board/calls.rs` has the requests.

## The cards

- Hermes sends small cards (`cards=compact`), which leave out what is empty. A whole one is read too. A state that the app doesn't know is under “To do” with its own word, and nothing is left out because of a field that is wrong.
- A task in “Triage” that an agent blocked again stays in its column. Only its details say “Blocked”, and have the field for the answer: `is_blocked` in `src/kanban.rs`.
- A small card doesn't say when its task was blocked or done. So the card says when it was made, and never a guess. The panel knows the time, from the events of the task.
- Times are compared with the clock of their machine, which Hermes sends with the board (`now`).
- The profiles that are hidden in the app are hidden here too. All agents are in the choice only if they have tasks.
- Several machines are shown together, and their name is on the card only then.

## Nothing moves by itself

- New rows are compared with the old ones, and only the difference is given to the list: `steps` in `src/board/cards.rs`. So a list stays where the user scrolled to. “Done” shows 20 more with each click, and while it is scrolled, a new card at the top takes none away from the end: `listed`.
- The panel is named by its machine and task, and not by a place in a column. So it stays while the task moves, and also when it is gone. What it knows stays as long as Hermes only can't be reached.
- Text that is the same isn't formatted again, and what the user folded stays folded.

## How it looks

- The user chooses between a list, which is the default, and the board with its cards (`View` in `src/board/list.rs`). Both have the same rows from `arrange`, so the same tasks, order, choices and “Show older”. Changing it keeps the open task, the choices and the place in the list.
- The choice is in `kanban-view.json`, a file of its own, so that earlier versions can read all of theirs. What is missing, broken or from a later version is the list.
- `Shape` in `src/board/page.rs` decides by the width of the tile, measured in the size of the text. The list has the panel beside it, or the panel is alone with a way back. The board has four columns, with the panel beside them, or all columns below each other, or the panel alone. Where only the panel is there in both views, the switch is not.
- In the list, a task is one line without a frame: the title, the word for a state that its section doesn't say, the machine if there are several, the agent and the time. Only a blocked one has a second line, with the start of its text, and never a third. It has a bell in the color of a warning, and no border.
- `line` in `src/board/list.rs` decides what a line says, without the UI, and has the tests. Where it is narrow, the machine goes first, then the agent, then the time, and the title keeps the space. What went is in the tooltip, below the whole title.
- Dots and bells of the list are in the same slot, so that all texts begin at the same place. The machine, the agent and the time have a column each.
- `TaskView` in `src/chat/kanban.rs` is what the chat and the panel share. Why a task is blocked, since when, and what happened are shown in the panel only. Don't make a second copy.
