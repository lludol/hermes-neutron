# Groups

Read this before you change groups, their agents, or the files with the arrangement of the tabs.

- A group is named by its id alone, since two connections can lead to the same one, and it is shown once. All calls for it name the profile that stores it, which can be another one than those of its agents.
- An agent is named by its `member_id`, never by its profile: two can both be `default`, on two machines. Its color comes from `rooms::members`, which keeps the colors of a group far apart.
- Who says something is told by a name and by the letters of `avatar`, and never by a color alone. Messages of the same agent in a row have one name above them. Names come from other machines, so they go through `rooms::clean`.
- An `@` at the start of a word opens the list of the agents, and so does the button: `src/room/mention.rs`. While it is open, Enter takes an agent and never sends. The list only writes text. Who is asked comes from `mentions` in `src/room/state.rs`, which reads the text as Hermes does, and the line below the box says it before anything goes out. A lead or Hermes chooses only for a new thread, and in one that goes on, all agents are asked: `RoomView::thread` in `src/room/send.rs`.
- In a message of the user, the handle of a member has the color of this agent. Nothing else has one, since a color says that this agent was asked.
- Links in what an agent writes there open only web pages, and no text names a file on a machine.
- The log shows what was said, and one line for what the user has to know. What only Hermes needs stays out of it: `kind` in `src/room/log.rs`.
- Each answer costs money. A message has one id from the start, and is sent again only by a click, with the same id. Nothing in a group is ever tried again by itself.
- What the user wrote is always in one place: in the message box, in `src/room/outbox.rs`, or in the log. The outbox belongs to no tab, and is on the disk before anything goes out. An answer of Hermes only counts for the message with its id.
- A message that wasn't sent, or may not have arrived, stays in the outbox until the user decides. Until then its group has the dot and says so in the list, also after a start and if Hermes has the group no more. It can be dismissed only if Hermes was asked for the log a minute after it went out: a question can overtake a message there, and words that are sent again as a new message cost money twice.
- Hermes is asked about a group when it says that it changed. Only one in view is asked about from time to time, as a backstop, and none that was ended.
- A group is renamed and deleted in `src/groups/change.rs` only, and only by the machine that has it. Elsewhere, the menu says why it can't be done. A lost answer to a new name is asked for again with the same `event_id`. A new name isn't news, so the group keeps its place and gets no dot.
- A group counts as deleted only if Hermes sends its tombstone, or says later that it is gone. Until then it stays in the list. `groups.disband` stops the agents and takes back all grants, or keeps the group if it can't. What the user wrote is lost with it only if the question said so.
- A question of an agent shows its avatar, its handle and its machine, since the name alone doesn't say where a command would run.
- `layout.json` has only chats, since earlier versions read it too. The arrangement with the groups is in `layout-groups.json`, and the one with all tabs in `layout-routines.json`. A new kind of tab needs a file of its own again.
- The agents of a group have no access to this computer, and nothing in a group offers it. What they ask for finds no chat, and the workspace refuses it.
- What lets a machine ask an agent of another one (`grant`) is a secret. It goes from one machine to the other in `src/groups/setup.rs`, and never into a file, a log or an error. Only a click gives one, for making the group or for “Connect again”, and a message only renews the one of an agent that has joined. The plan of a group is saved before each grant. If making a group fails, all of it is taken back, and what can't be is tried again when the machines are connected.
