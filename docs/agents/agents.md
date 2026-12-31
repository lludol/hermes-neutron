# Agents

Read this before you change the page of the agents, their one chat, the pinned photos, or what agents write to each other.

## The one chat of an agent

- An agent is a profile, and has one permanent chat: the one with the exact title “Bot Chat” in that profile (`TITLE` in `src/agents/roster.rs`). The title is what it is known by, and never an id that was saved. Hermes hides it, so the lists of chats don't have it. The user never sees that title: the tab, the notifications and the errors say the name of the agent.
- `profiles.list` gives `canonical_session` for each profile. `id` stays the same, and events and `session.active_list` use it. `resolved_id` is the one to open, and another one after a compression: `ChatView::set_permanent` takes it over. If the field is missing, nothing is known of the chat, such as for a profile that Hermes doesn't serve. `null` means that it found none, or couldn't read them. A Hermes that gives the field for no profile has no section “Agents”.
- Only the first message makes the chat, in `find_or_make` of `src/agents/find.rs`. Right before, Hermes is asked for the title, and only an empty list proves that there is no such chat. Rows with other titles are from a Hermes that ignores the question, and prove nothing. If two make it at once, Hermes refuses the title to one of them, which takes the other chat. There is never a second one, and the words are back in the box after every failure.
- An empty tab of an agent isn't kept for the next launch, but its draft is: `draft_key` in `src/workspace/agents.rs`.
- It isn't renamed, deleted or moved to a project, and it is archived only by “Start over…”, since the next message would make another one. `/new`, `/reset` and `/clear` compress it and say that it goes on. The button and the shortcut for a new chat make an ordinary one.
- In the layout, its tab is a chat with `is_permanent`, which an earlier version reads as a chat like any other: `AgentTab` in `src/tiles.rs`.

## Starting over

- “Start over…” archives the chat, and the next message makes a new one. When a user archives the chat “Bot Chat”, Hermes takes its title away, shows it, and clears what would let it come back by itself. After that it is a chat like any other, also when it is restored.
- Hermes doesn't refuse to archive a chat that it works in. So `archive_once` in `src/agents/start_over.rs` asks in this order: which chat has the title, its version, what goes on in it (`session.resume` without messages, then `subagent.roster`), and only then the archive, once, with that version. If the version is old, all of it is asked again, 3 times at most. A command in the background doesn't count, since it can be a server that never ends.
- Without a clear answer, the title says what is true. The app looks for it a few times, and never sends the archive again. A chat that still has it after that stays as it was here, and the user is told that nothing is sure.
- Until Hermes has archived it, nothing changes here, but nothing can be sent to the chat either: `ChatView::hold`.
- A list of agents that was asked for before the archive can still have the old chat: `keep_newer` in `src/agents/roster.rs`. The tab becomes a new `ChatView` in the same place, so no late event of the old chat can reach it.
- The words, the files and what was dictated go to the empty tab. A quote doesn't, since its message is in the old chat. Questions on the side and what was written to subagents or for a goal stay with the old chat: `Unsent::split`.
- The old chat is called “NAME until 30 Dec 2026” then, with a number if that is taken. If only this fails, starting over has worked.

## The page and the pins

- A row has the signs and the dot of the list of chats, by the same code: `Sidebar::sign` in `src/sidebar/permanent.rs`. So these chats are read and unread by the rules of [list.md](list.md), but they are never in that list or its number.
- Profiles that are hidden in the list are hidden here too. An agent that was pinned stays pinned.
- The pins are in `pinned-agents.json`, by machine and profile, with the last name for a machine that is offline. A click on a photo shows the chat and leaves the section as it is. In a low window only the photos scroll.
- A photo is the only thing besides dots that is round: `face` in `src/theme.rs`. Hermes doesn't say when a photo changed. So it is asked for once, and again only if `ui_meta_revisions` has another number for the profile. One that is gone, by `has_avatar`, isn't shown any more.

## Asking Hermes

- `profiles.list` is asked when a machine connects, when the page opens, and after a turn in the chat of an agent. During a turn, `sessions.changed` comes every two seconds, and is no reason: `Agents::ask_after_turns`. It is also asked every 15 seconds, only while the window is in use and the page or a pin of that machine is shown. This is an exception to “Hermes is asked when it says that something changed”: what a messenger or another profile does isn't always told.
- Hermes answers `profiles.list` and `profiles.get_asset` in turn with everything else on a connection (`tui_gateway/ws.py`), and reads the files of all profiles for it. So they have a connection of their own, `Line`, with one question at a time.

## What agents write to each other

- Only in its permanent chat has an agent the tool `message_agent`. A call is a row in its place, also if the steps aren't shown, like a task that was handed out: `Asked` in `src/dm.rs`, drawn in `src/chat/dm.rs`. Its answer says only that the message is on its way. What Hermes refused is no row.
- The reply comes later, in the notice about the process that waited for it. `src/transcript/dm.rs` gives it to the row whose tool named that process, if there is exactly one, and only then hides the notice. If it isn't sure, the notice stays: another form, a start that was cut off, or a process that nobody knows. A notice looks for its message further up as soon as it is drawn.
- What the process writes has three forms: JSON with `outcome`, the same with `replies` for several agents, and plain words if the other agent is on another machine. Any command can write plain words. So those of `hermes peer dm` count only if the notice names the command of `dm_delivery.py` that runs it. With the exit code 0 they are the reply, whatever they look like, and else they say why there is none.
- Hermes can store the notice about a process without saying that it is its own. A row with no metadata at all that is exactly such a notice (`dm::ends`) is never a message of the user, for any command: `unnamed_notice` in `src/transcript/dm.rs`. What a person wrote has a `submission_id` there, and stays theirs, also if they pasted a notice.
- “Waiting” is only there if Hermes will tell the chat about the reply. If the agent looked at the process itself, Hermes may say nothing any more, and the row has no state. For several agents it says how many answered.
- `Message from 🤖 NAME (@handle): ` at the start of a message is how Hermes signs the message of an agent. If a routine sent it, `, sent by a routine, nobody reads your reply here:` is after the bracket, and then an empty line. `Letter::parse` takes only these two forms, and all else stays the message of the user that it was. A letter isn't what the user wrote, so it can't be edited, sent again or brought back with Up.
- A letter and all of the turn that it started are one closed line in the middle, and a click opens or closes them. It is the box of a kanban notice, with its rules ([messages.md](messages.md)): where it ends, what stays open, what opens it by itself, and the loader. Only three things differ: it is closed until the user opens it, since that turn is for the other agent, closed it has no frame, and letters never share a box.
- What an agent writes after the message of a routine is for the user, since nobody else reads it (`is_from_routine`). So that box is open from the start, by the rules of a notice, and its head is one line of the message. The button at its end shows all of the message, and so does the search or a quote that leads there. Folded, it is a line like any other letter.
- If the row of a message is folded away with a letter, the notice with its answer is a line too, “NAME answered”, and a click shows all of the answer. It goes away while the row can be seen: `ChatView::folded_messages`. What the agent writes after it stays a normal answer, since there it tells the user about it. In a closed box of a kanban notice, the notice stays hidden with the row.
