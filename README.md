# hermes-neutron

A small, fast, native desktop client for [Hermes Agent](https://github.com/NousResearch/hermes-agent). A neutron is what you get without the electron.

This is an unofficial client. It is not made or endorsed by Nous Research.

| Light | Dark |
|---|---|
| ![The app in light mode](screenshots/light.png) | ![The app in dark mode](screenshots/dark.png) |

## Why

Because I am pissed off by slow and buggy Electron web apps.

And because I used maybe 10% of the features of the Hermes desktop app, and didn't want to pay for the rest with lag and bugs.

It began as that 10%. By now it does nearly all that I do with Hermes every day, still with no browser inside. It is written in Rust with [GPUI](https://github.com/zed-industries/gpui), the UI framework of the Zed editor, which draws on the GPU.

## What it can do

- **Your agents as a team.** Each one has a permanent chat and a photo, and can be pinned to the bar at the left. Tell one to coordinate, and see whom it asked and what came back.
- **A calm chat.** What agents say to each other is one line until you click. What they write to you, such as after a task has ended, is there to read.
- **Tasks on the kanban board**, followed live in the chat that handed them out.
- **Go back to any message** that you wrote, and run the chat again from there.
- **Several machines and several chats side by side**, with groups, routines, one inbox, a terminal and your usage.

In detail:

| | |
|---|---|
| **Agents** | The one permanent chat of each agent on a page of its own, with its photo, the last message and what it does now, from all machines. Pin agents to the bar at the left. Start over with an agent: its chat moves to the archived chats (needs Hermes 1.1.2) |
| **Agents among themselves** | See whom an agent asked, what it wrote, whether there is an answer yet, and the answer, also from an agent on another machine. A message from another agent and the reply to it are one line until you click, and open by themselves only if they need you. If a routine sent the message, you see the reply at once, since it is for you |
| **Kanban tasks** | See each task that a chat hands out as a row that says how it is now. When it ends, the notice and what Hermes says about it are one box, which a click folds. The whole result, files, comments, the tasks before it and the chat that worked on it are one click away. If a task waits for you, answer it there, and it goes on. In the chat of its worker, the answer takes the place of the message box, since Hermes reads no messages there any more |
| **Kanban board** | A tab beside your chats, or over the full width, with what your agents are doing on all machines: blocked, running, to do and done. See them as a list with one line for each task, or as a board with cards. It is live while you look at it. A click on a task shows the whole task: why it is blocked, the result, files, comments and what happened, and opens the chat that worked on it. Choose an agent, a board or a machine. You can answer a task that is blocked, and it goes on. Nothing else there changes a task |
| **Today** | A tab beside a chat, from its menu: what needs you, what your agents work on, what waits, and what got done today, for this chat or for all. Everything that is blocked is always there, from all chats and machines, with the reason and a field for your answer. A click on a task shows all about it |
| **Chats** | Several side by side, search, pin, archive, projects, tags, shared read state, switch the model, save a chat as a Markdown file, copy its ID |
| **Diagrams and formulas** | Mermaid diagrams are drawn in the colors of the app, also while Hermes writes and in groups. Click one to see it large, or show its code. Formulas in LaTeX are drawn between the words or on a line of their own, and notes, tips and warnings are colored boxes |
| **Messages** | Write, queue, edit and retry them, reply to a certain one, copy a whole one, and see when each was written. The pointer on a link shows where it really leads. Go back to an earlier one and run the chat again from there. Change the last waiting message, or push the first one into the running work. If Hermes answers several waiting messages at once, you see only what you wrote. One quiet line says what Hermes learned after a turn, or that the model changed. `@` suggests files and folders, `/` suggests and runs the commands and skills of Hermes, and Up brings back earlier messages |
| **Files and voice** | Send and get files, with one copy of each, and copy a picture or a file with a right click, or show it in its folder. Play a sound in the chat. Dictate a message, and have an answer read aloud, with a button that you turn on in the settings |
| **Questions and permissions** | Answer them in the chat, and see the change of a file before you allow it (needs Hermes 1.1.2). Connect an app in your browser, or allow Hermes to set up an MCP server, a plugin or a skill, when it asks for it: you see before what it runs or where it comes from. What Hermes warns of, such as a full disk, is one line above the message box |
| **While Hermes works** | Follow its to-do list live, ask something on the side, see and stop subagents and background commands, follow what one subagent does and correct it, see at once what you write in another app. Set a goal or a loop, with which Hermes goes on by itself, always with a limit, and pause or stop it. See how full the context of a chat is and what fills it, and compress it. Cards for limits |
| **Inbox** | The results of routines from all machines, with a desktop notification for new ones. A failed run says so in its row (needs Hermes 1.1.3). Mark all as read, and delete one result or all that you read. Archive them instead, with Undo (needs Hermes 1.1.3); they are then among the archived chats |
| **Groups** | Talk with agents of several machines, also of those without a public address that Hermes has saved (needs Hermes 1.1.2), `@`, permissions, search, make, rename and delete a group, change its agents, give it a purpose and notes that all agents see. Dictate a message, and have an answer read aloud, with a button that you turn on in the settings |
| **Routines** | Make, change, run, stop, pause and delete them, start from a template, choose their model and skills, see earlier runs. A reply to an earlier run goes on in a new chat (needs Hermes 1.1.3). See in the chat what Hermes did to one, and undo a new one that it saved without a question (needs Hermes 1.1.0) |
| **Your computer** | Commands and the screen, only after you allow it |
| **Terminal** | A shell on the machine of Hermes in a tab, beside your chats and without SSH, such as for `hermes auth add anthropic`. Choose the machine and the profile. Colors, programs with the whole screen, the mouse, long links with Ctrl+click, and the same shell again after a lost connection |
| **Usage** | A tab beside your chats, or over the full width, with cards for the tokens of this month or the last 7, 14, 30, 60 or 90 days, and what they would have cost at API prices, by day, model and profile, from all machines, also for one provider alone. A chart shows the price or the tokens of each day, divided by profile. What you really spent at OpenRouter, and the credits that are left. How much of your plans is used and when that resets, here and below the message box |
| **Settings** | Four pages with a menu beside them: machines, chats, appearance and this computer. Several machines, the default model of each profile, three sets of colors, light and dark mode, fonts (also one of its own for the terminal) and text size, a button to read answers aloud (off at first), how long opened files are kept. A notice when Hermes can't renew the sign-in of Anthropic, OpenAI Codex or Nous any more, with the command that renews it and a terminal to paste it into (needs Hermes 1.1.0) |

### Compared with the official app

As of Hermes 1.1.1. Both talk to the same Hermes, so you can use them side by side: chats, groups, routines, and what you have read are the same in both.

| | Here | Only in the official app |
|---|---|---|
| **Agents** | Their permanent chats, pins, starting over, and what they write to each other | Making and changing agents, their photos, and sections for them |
| **Chats** | Nearly all | Branching a chat, asking for another answer to the same message, tasks in the background, suggested messages, undoing changes of files |
| **Groups** | Nearly all | Choosing who leads and how agents are asked. Agents of other machines can't be added or removed later in either app |
| **Inbox and routines** | All that I use | |
| **Kanban board** | What is on it, live, from all machines, what of it belongs to a chat and got done today, and answering a task that is blocked | Making and moving tasks, and other changes |
| **Usage** | Tokens, prices, plans, OpenRouter | Billing of Nous |
| **Your computer** | Commands and the screen, allowed for each chat | A saved permission for each agent |
| **Voice** | Dictating and reading aloud | Live voice chat |
| **Setting up Hermes** | Machines and default models | Skills, tools, plugins, connected apps and MCP servers, apart from what Hermes asks for in a chat, API keys, passwords, profiles, memory, messengers, signing in to other providers than Anthropic |
| **Terminal** | A shell on the machine of Hermes, only after a click | Agents can read it. A terminal on your own computer |
| **Other parts** | | Browser preview, projects (this app only shows them), pets |

What is missing is left out on purpose, see the [roadmap](#roadmap).

## Roadmap

Everything that was planned works. What is left waits for something else, or is left out on purpose. The names of the API are from Hermes 1.1.0, and from 1.1.1 where it says so.

<details>
<summary>What is left</summary>

#### Later

- Delete the copies in `vendor/` when a release of GPUI uses the first Wayland seat ([zed-industries/gpui#205](https://github.com/zed-industries/gpui/issues/205)) and doesn't read all fonts at the start ([zed-industries/gpui#92](https://github.com/zed-industries/gpui/issues/92)), see [`vendor/README.md`](vendor/README.md).
- After a new Hermes, check whether 1 % of a limit of Anthropic still arrives as 100 (`_usage_windows` in `agent/account_usage.py`). If not, delete `trusted` in `src/limits.rs`.
- After a new Hermes, check whether it sends the weekly limit of Fable (`weekly_scoped` in the answer of Anthropic), which it leaves out in 1.1.0. The line would show it by itself.
- Making and changing agents, their photos, and sections for them (`profiles.create`, `profiles.set_asset`, `profiles.configure`).
- Change more of a task from the kanban board: comment on one that runs, move and make them.
- After a new Hermes, check whether it still refuses messages in the chat of a worker whose task has ended (`stale_kanban_claim`, `bind_worker_context` in `gateway/session_kanban.py`). If not, such a chat can have its message box back: `src/chat/worker.rs`.
- A row for the first message in the chat of a worker of the kanban board, which looks like the notice about the end of a task.
- Branch a chat from a message (`session.branch`).
- Ask for another answer to the same message.
- Previews and widgets of Hermes (event `preview.open`, `::preview`). Until then, such a line in an answer is the box of its file.
- A list of the files that a turn changed.
- Emoji reactions, and cards of plugins (events `message.reaction` and `plugin.card`).

#### Not planned

Left out on purpose for now, as of Hermes 1.1.1, so that nobody has to look again. The app stays small without them, and the official app or Hermes itself can do them.

Decided against:

- A task in the background (`prompt.background`): the API has no way to stop one, and it seems that nobody is asked when it needs a permission. A new chat does the same and has both. The app still shows the result of one that was started elsewhere.
- The next message, suggested in the empty box (event `prompt.suggestion`): Hermes makes one more request to the model after most replies for it.
- Undoing changes of files (`rollback.*`).
- Cleaning up empty and old chats at once (`/api/sessions/empty`, `/api/sessions/prune`): Hermes deletes old ones by itself, if you turn that on there (`sessions.auto_prune`, `retention_days`).
- Stopping and going on with a message in one step (`session.redirect`): stopping already begins the message that waits, and keeps its files.
- Signing in to Anthropic within the app: Anthropic doesn't permit other apps to offer that. The app shows the command and opens a terminal, and does nothing in it.
- Signing in to Nous and OpenAI Codex within the app (`/api/providers/oauth/{id}/start`, `/api/providers/oauth/{id}/poll/{session}`): not needed for now.
- Agents that read or write the terminal (`terminal.*`): it is a shell with all rights, and only for you.

Whole areas that the app doesn't have, compared by the names in the API only:

| Area | In the API |
|---|---|
| Skills and tools | `skills.*`, `tools.*`, `toolsets.list` |
| Plugins | `plugins.*` |
| Connected apps and MCP servers | `connectors.*`, `mcp.*` (the app only answers when Hermes asks for one in a chat) |
| API keys and saved passwords | `model.save_key`, `vault.*` (the app only answers when Hermes asks for one) |
| Making and changing profiles | `profiles.*` (the app only shows the agents) |
| Memory, and all that Hermes learned | `learning.*` (the app only shows the line after a turn) |
| Messengers and webhooks | event `platforms.changed`, and pages of the official app |
| Browser preview | `preview.*`, `browser.manage` |
| Changing projects | `projects.*` (the app only shows them) |
| Billing of Nous | `billing.*`, `subscription.*` |
| Pets, themes of Hermes, onboarding | `pet.*`, `theme.*`, `onboarding.*` |

</details>

## What it uses of Hermes

It talks to your own Hermes gateway, and uses only a small part of its API.

<details>
<summary>All parts of the API that it uses</summary>

| HTTP | For |
|---|---|
| `POST /auth/password-login` | Signing in |
| `GET /api/profiles` | The profiles that a new chat can have |
| `GET /api/profiles/sessions` | The chats of all profiles, with the pinned and the archived ones |
| `GET /api/sessions/search` | Finding chats by their messages |
| `GET /api/sessions/{id}` | Whether an older chat was read in another app, whether a chat has news before it is marked as read, and whether it is a run of a routine |
| `GET /api/sessions/{id}/latest-descendant` | Which ids a chat has had, since it gets a new one when it is compressed. Only for the chat of a tab “Today”, once after each connection, and whether that chat is gone |
| `PATCH /api/sessions/{id}` | Renaming, pinning, archiving and restoring a chat or a result in the inbox (needs Hermes 1.1.3 for a result), moving it to a project, and marking it as read or unread |
| `DELETE /api/sessions/{id}` | Deleting a chat |
| `GET /api/sessions` | Whether you replied to results of routines, before the app asks to delete them |
| `POST /api/sessions/bulk-delete` | Deleting results in the inbox. One call without any chats asks after connecting whether Hermes has it, and deletes nothing |
| `POST /api/chat/image-upload` | Sending images |
| `POST /api/audio/transcribe` | Writing down what you dictate. Once for each click on “Done” or “Try again”, or their key |
| `POST /api/audio/speak` | Reading an answer aloud, piece by piece, only after a click |
| `GET /api/audio/voice-config`, `GET /api/tools/toolsets/stt/config` | Whether a profile can do both, and with which service. The first answer also has the keys of these services, which the app neither keeps nor uses. The second one is only asked if the first one leaves it open |
| `GET`, `POST`, `PUT` and `DELETE /api/cron/jobs…`, `GET /api/cron/delivery-targets` | Your routines (cron jobs) and their runs: showing, making, changing, running, stopping, pausing and deleting them, undoing one that Hermes made in a chat (`undo_session`), and whether a new result failed, for its notification |
| `GET /api/cron/blueprints`, `GET /api/skills` | The templates for a new routine, and the skills that one can use. Asked when its form opens, and when you open the list |
| `GET /api/sessions/{id}/messages/around` | What Hermes answered when it changed a routine, handed out a task or wrote to another agent in a chat, which the stored messages leave out |
| `GET /api/analytics/models`, `GET /api/analytics/usage` | The usage: tokens, chats and API prices by model and by day, for each profile. Only asked while you see its tab, apart from one question after connecting, whether Hermes has it |
| `GET /api/model/options`, `POST /api/model/set` | Showing and choosing the default model of each profile, choosing the model of a routine, and how much of its plans is used (`usage`, `plan_usage`). The usage takes the names of the providers from it too |
| `GET /api/credentials/pool` | Which old sign-in for Anthropic a new one replaces, for the command that the app shows. Only asked when you open “How to renew”, and after “Check again” if it still doesn't work. Only the ids are kept |
| `GET /api/fs/download` | Showing, opening and saving the files that Hermes sends |
| `POST /api/webapp/socket-ticket?socket=host-terminal` | A ticket for one connection of a terminal, only after you opened one |
| `POST /api/webapp/socket-ticket?socket=plugin&plugin=kanban` | A ticket for one connection to the events of a kanban board, only while you see its tab or “Today” |
| `GET /api/plugins/chat-tags/tags` | Tags, with the plugin [Chat Tags](https://github.com/lludol/hermes-chat-tags) |
| `GET /api/plugins/kanban/tasks/{id}` | All about a task on the kanban board, when you unfold its row, or open its card on the board. Also how a task is that a chat handed out, while you see its row: once, and every 30 seconds until it is done or needs you. In the chat of a worker, how its task is, when you open or see it, after a turn, and a few times after your answer. For “Today”, once for each task that is blocked, new or just done, and for those that wait while you unfold them. Without that plugin, the app shows what the chat says |
| `POST /api/plugins/kanban/tasks/{id}/comments`, `PATCH /api/plugins/kanban/tasks/{id}` | Your answer to a task that is blocked, and then giving the task back to the workers (`status: ready`). Only after you send one, once for each |
| `GET /api/plugins/kanban/boards`, `GET /api/plugins/kanban/board` | The kanban board. Read when it comes into view, and again when something changed there, at most every 2 seconds. Without the WebSocket for that, every 15 seconds while you look at it. Nothing is asked while you don't see it, apart from one question after connecting, whether Hermes has boards, and one in the chat of a worker, on which of them its task is. “Today” reads all boards, at first with the whole cards (without `cards=compact`), and shares each later read with the board |

| WebSocket | For |
|---|---|
| `session.create`, `prompt.submit` | Starting a chat and sending messages, also as a reply to a certain one (`reply_to`) |
| `session.resume`, `session.transcript`, `session.events.since` | Reading a chat and following it live, with the to-do list of Hermes (`todo_state`, events `todo.updated` and `tool.complete`) and the messages of other apps (`user_text` and `user_attachment_refs` of the event `message.start`, since Hermes 1.1.1). Which messages a row has that Hermes joined (`display_metadata.submission_ids`), to take off the lines about their pictures that Hermes 1.1.2 adds |
| `profiles.list`, `profiles.get_asset` | The agents with their permanent chats, and their photos. Asked after connecting, when you open their page and after a turn in such a chat, and every 15 seconds while you see the page or a pinned agent. This has a connection of its own, since Hermes answers nothing else on it meanwhile |
| `session.list`, `session.create`, `session.title` | Only for your first message to an agent: looking whether it has its permanent chat, and making it if not |
| `session.active_list` | Showing where Hermes works or waits for you |
| `complete.path` | Suggesting the files and folders of the chat's folder after `@`, on the machine of Hermes. A new chat has none before its first message |
| `commands.catalog` | Suggesting the commands and skills after `/`, for this chat and its profile. Asked each time the list opens. Without it, there is no list, and a text with `/` is a normal message |
| `slash.exec` | Running a command, once for each Enter: `/status`, `/diff`, `/reasoning`, `/review`, `/version`, your own commands and those of plugins, and getting the message for `/plan`, `/learn`, `/init` and skills. This has a connection of its own for commands with output |
| `subagent.roster`, `subagent.list`, `process.list` | Showing where subagents and background commands go on |
| `subagent.interrupt`, `process.kill` | Stopping one of them |
| `subagent.tail`, `subagent.steer` | Following the steps of one subagent while it is in view, and sending it a correction |
| `session.transcript` with `subagent_id` | Looking whether a subagent has read a correction |
| `session.control.read`, `session.control`, event `session.control.update` | Showing the goal, the loop and the heartbeat of a chat, and pausing, resuming and ending them |
| `command.dispatch` | Only `/goal` and `/loop`, after a click on “Start” in the form: making a goal and setting its limit, or making a loop |
| `cli.exec` | Only `hermes -p PROFILE usage --provider openrouter --json`: what was spent at OpenRouter. Only while you see the usage, for profiles that have OpenRouter, and at most every 5 minutes or after “Refresh”. And `hermes machines list --json`: which machines Hermes has saved, for the agents of a group. Only once when you open “New group” with several machines, or after “Connect again”. Only the ids are kept in memory, and no address or login |
| `projects.list` | The projects, and where a new chat in one starts |
| `inbox.list`, `inbox.read` | The inbox with the results of your routines (cron jobs), and marking them as read or unread. Which runs failed, and whether archived ones leave the list, needs Hermes 1.1.3 |
| `groups.capabilities`, `groups.list_all`, `groups.list`, `groups.state`, `groups.log` | Showing your group chats, following them, searching in them, and looking whether somebody else changed the notes |
| `groups.create`, `groups.disband`, `groups.peer.*` | Making a group, also with agents of several machines, and taking it back if that fails. `groups.peer.reachable` asks which agents Hermes reaches over its saved machines, and `groups.peer.seat` lets one join over such a machine. Both only go to a Hermes that says it has them (1.1.2), and have a connection of their own, since Hermes answers nothing else on it meanwhile |
| `groups.rename`, `groups.members.update`, `groups.disband` | Renaming a group, changing its agents, and deleting it |
| `groups.context` | The purpose and the notes of a group. Who answers in it is never sent, so it stays |
| `groups.send`, `groups.stop`, `groups.continue`, `groups.approve`, `groups.retry`, `groups.attachment.*` | Talking with a group |
| `prompt.history.list`, `prompt.history.add` | Bringing back earlier messages with Up and Down in an empty message box. The history belongs to a profile, is shared with the other apps of Hermes, and only its owner gets it. The app keeps it in memory only |
| `session.interrupt` | Stopping Hermes. With `hold_queue`, this also pauses a goal |
| `session.export` | Saving a chat as a Markdown file, with the keys and passwords that Hermes recognizes hidden |
| `prompt.cancel`, `prompt.resume_queue` | The queue of messages |
| `prompt.steer_queued` | Pushing the first message of the queue into the running turn |
| `prompt.btw` | Asking a question on the side, with the answer in the event `btw.complete`. One without any text asks after connecting whether Hermes has it, which Hermes refuses for free |
| `prompt.replace_queued` | Changing the text of the last message of the queue, or what it replies to |
| `prompt.resolve_unknown` | Going on after an answer that Hermes may not have finished |
| `provider.auth.status`, `provider.auth.refresh` | Saying when the sign-in of a provider stopped working, with the event `provider.auth.changed`, and checking it again after you renewed it. The app only shows the command for that, and never runs it |
| `model.options`, `session.mutate` | Changing the model of a chat |
| `session.mutate` | Editing your last message, or going back to an earlier one and sending it again |
| `session.context_breakdown`, event `session.usage` | How full the context of a chat is, and what fills it. The first one is asked while its popup is open, and once in the background if the number isn't known |
| `session.mutate` | Compressing a chat, only after a click on “Compress now”. This has a connection of its own, since Hermes answers nothing else on it meanwhile |
| `approval.respond`, `clarify.respond` | Permissions, with the change of a file (`file_diff`), new routines that Hermes suggests, and questions |
| `connection.respond`, `connectors.operation.status`, `connectors.operation.wake`, events `connection.request` and `connection.update` | Connecting an app and setting up a server, a plugin or a skill, when Hermes asks for it (`pending_connection` in `session.resume`). An answer goes out once for each click. The second one looks what became of it, and the third one says that you are back from the browser |
| Events `review.summary`, `notification.show` and `notification.clear` | What Hermes learned after a turn, and its warnings |
| `sudo`, `secret`, `vault.*` | Passwords that Hermes asks for, which are never saved or logged |
| `/api/host-terminal` | A terminal: what you type, what the shell writes, and its size. A socket of its own for each one, which also ends the shell when you close the tab or the app |
| `/api/plugins/kanban/events` | That something changed on a kanban board. A socket of its own for each board that is shown, only while you see its tab or “Today” |
| `client.capabilities`, `device.*` | Telling Hermes about your computer, and its commands and screen, see below |

</details>

## Group chats

In a group, you talk with two to six agents, and they see what the others say. This needs a Hermes with groups, such as 1.0.8. The page of the groups is only there if one of your machines knows them.

- Every agent that is asked answers, and each answer costs money. The line below your message says who will be asked at first, and these agents can ask others. Type `@` and choose an agent, such as `@work`, to ask only this one.
- The agents can be on different machines, if all of these are connected in the app when you make the group. One machine keeps the group and asks the others, so it must be able to reach them. If a part of this fails, the app takes back what is there already.
- There are two ways to reach another machine. Hermes 1.1.2 can use the machines that are saved in it, if the other one has 1.1.2 too. These need no public address and no API server. Otherwise, the other machine needs both. The app takes the saved machine if there are both ways, and says for each agent that can't be chosen what would help.
- The app doesn't save, change or remove machines in Hermes. Do that in Hermes itself, on the machine that keeps the group. Those of Hermes Cloud aren't offered, since asking them would wake them.
- For each agent of another machine, that machine gives the one with the group a permission to ask it. The app hands it over and keeps it nowhere. It works for a day, and the machines renew it for up to 30 days. The app renews it too when you write. Over a saved machine, Hermes gets and renews the permission by itself, and it never passes through the app. If such a machine is off, what you ask its agent waits until it is back.
- Agents in a group can't use your computer.
- To rename a group, change its agents, its purpose or its notes, or delete it, right-click it, or use the button beside its tab. Only the machine that keeps the group can do that, so it must be connected.
- A deleted group is gone for you and all its agents, and can't be brought back. Agents that still work are stopped first, and the permissions to ask agents of other machines are taken back. If one of these machines can't be reached, the group stays, and you can try again later. Hermes keeps a hidden copy for up to 90 days before it erases it.
- Agents of the machine that keeps the group can join and leave at any time while nothing goes on in the group. What an agent wrote stays when it leaves. Agents of other machines can only be chosen when you make the group: Hermes can't add or remove them later.
- All agents read the purpose and the notes before each answer, so a long text makes each answer cost more. Hermes takes up to 500 letters for the purpose and 4 KB for the notes.
- If a message couldn't be sent and can't be saved on this computer either, the app asks before it closes. It asks too if the files of such a message would be lost, since only its words are saved.

## Commands on your computer

Hermes can run commands on the computer that the app runs on, and use its screen. This is off, and you turn it on for one chat with the screen button below the message. Hermes can also ask for it in a chat when it needs your computer, and you allow or refuse that there. Then:

- The app asks once for the chat. After that, commands and the screen work there without another question from the app. Hermes itself still asks about commands that it finds dangerous, unless you turned its approvals off (`/yolo`).
- A line above the message says that the chat can control your computer, for as long as it has the access. “End access” in it ends that at once, also while the connection is lost.
- It is only for that chat. Another one has to ask you first.
- Its other tools, such as those that write files, are refused.
- It ends, with everything that still runs, when you click “End access”, turn it off in the settings, close the tab or the app, archive or delete the chat, or remove its machine or change its address or login. It also ends if Hermes can't open the chat any more. It is never saved.
- A lost connection doesn't end it, such as when Hermes starts again after an upgrade. What runs on your computer goes on, and once the connection is back, the chat can use your computer again without asking. There is no time limit.

So that Hermes can ask, the app tells each of your machines about your computer when it connects: its name, system and processor, your user name, your home folder and the one for temporary files, your shell, the version of the app, and an id that stays the same. All chats of the machine know this, also those that you never let use the computer, and so may the provider of their model. If you don't want that, turn off "Let Hermes ask for this computer" in the settings. No chat can use it then, and new chats don't learn of it. Chats that knew it already may keep what they were told, and their model may still see it. The app still sends the id, to say that this is off.

Commands have all your rights, and the app doesn't show them to you before they run. So it can't protect you from a Hermes machine that somebody else controls, or from a model that was tricked. It needs `bash`, so it doesn't work on Windows.

### Your screen

Hermes can also look at your windows, click and type. This works on Linux, with Hermes 1.0.8, if [`cua-driver`](https://github.com/trycua/cua) is in `~/.local/bin`, in your `PATH`, or where Hermes installs it (`~/.hermes/tools`). Start the app again after you install it. Hermes 1.0.8 is made for version 0.76.3.

- It comes with the same “Allow” as commands, and ends with it.
- For the screen, the app runs only what Hermes needs for it, which it writes itself, and no click or key goes to the app. This doesn't hold for commands, which can do all that you can.
- What it sees goes to your Hermes machine and to the provider of its model. What it types is as powerful as what you type, for example in a terminal.

On Hyprland, the driver alone sees windows and presses some buttons. To type and to click anywhere, it needs its [plugin](https://github.com/trycua/cua/tree/main/libs/cua-driver/hyprland-plugin), built with `-DCUA_HYPRLAND_INPUT=ON` for your exact version of Hyprland, and built again after each update of it. It types into the window in front only if your keyboard layout gives the same characters as the plain US one: `us` and `us(altgr-intl)` do, `us(intl)` with its dead keys doesn't.

## Run it

You need [Rust](https://rustup.rs) and a running Hermes gateway.

```bash
git clone https://github.com/lludol/hermes-neutron
cd hermes-neutron
cargo run --release
```

To have it in the launcher of your Linux desktop, run `./install.sh`. It builds the app and puts it into `~/.local`, for your user only. Run it again after `git pull` to update, or `./install.sh remove` to take it away.

To dictate, the app needs `pw-record`, and to read aloud or to play a sound `pw-play` or `paplay` (PipeWire or PulseAudio). Without them, the buttons aren't there. The button to read an answer aloud is also off until you turn it on in the settings, under “Chats”.

The first launch asks for the address, username and password of a machine that runs Hermes. The gear at the bottom left opens the settings later, to add, edit or remove machines.

Only gateways that you host yourself, with a username and a password, work for now. The address must use https, except on this computer.

## Where things are kept

- **Passwords** are in the keyring of the OS only: the Secret Service on Linux (GNOME Keyring, KWallet or KeePassXC), the Keychain on macOS, and the Credential Manager on Windows. Without a keyring, the app says so and saves no password.
- **Machines**, without their passwords, are in `~/.config/hermes-neutron/machines.json`.
- **Favorite models** are in `~/.config/hermes-neutron/favorite-models.json`.
- **Files that you open** are copied to `~/.cache/hermes-neutron/files`, with one folder for each chat or group. Copying a file, or showing it in its folder, counts as opening it. The files of an earlier version move there by themselves after the first start. A copy is deleted when you didn't open it for 30 days, or 7 or 90 if you choose that in the settings, and when you archive or delete the last chat that shows the file. “Clear now” in the settings deletes all of them. A copy that you edited is only deleted there, and only if you say so.
- **Files that you save** go to the folder `Hermes` in your downloads. The copy moves there if there is one, and the app never deletes anything there. A chat that you save as a file goes where you say.
- **Which files you opened or saved**, and which chats show them, is in `~/.local/state/hermes-neutron/files.json`. The folders that the app made for them are in `files-folders.json` beside it.
- **When you last saw which chat** is in `~/.local/state/hermes-neutron/seen.json`. Hermes is told which chats you read, so that its other apps know it too.
- **When you last saw which group** is in `seen-groups.json` in the same folder. A message to a group that wasn't sent or may not have arrived, and groups of several machines that aren't complete yet, are in `groups.json` there, until that is settled. When you renamed a group or changed its notes is there too, so that this doesn't count as news.
- **A message that you change or send again** is in `resends.json` and the folder `resends` there, with its files, until Hermes has it.
- **Colors, light or dark mode, fonts, text size**, whether steps are shown, whether Hermes may ask for your computer and what a notification of a new result says are in `~/.config/hermes-neutron/preferences.json`.
- **Open chats, groups and routines** (their ids and titles), the width of the sidebar, which projects are open and which profiles are hidden are in `~/.local/state/hermes-neutron`.
- **Which agents you pinned** is in `pinned-agents.json` in the same folder.
- **Which notices about a sign-in you dismissed** is in `dismissed-sign-ins.json` in the same folder.
- **The id of your computer**, which Hermes knows it by, is in `~/.local/state/hermes-neutron/device-id`. It is random, and allows nothing.

`cargo test` runs the tests, which need no gateway. Only Linux is tested, also on GitHub for each pull request. Copying pictures and files works on Wayland. X11 has no “Copy” for them, and macOS and Windows have it only for pictures, which nobody has tried yet. Dependencies are only updated to versions that are at least a week old: `.cargo/config.toml`.

## License

[MIT](LICENSE). The icons in `assets` are, except for the one of the app itself, from [Lucide](https://lucide.dev), under [their own license](assets/LICENSE-LUCIDE). Formulas are drawn with the fonts of [KaTeX](https://katex.org), which are in the app under the [SIL Open Font License](assets/LICENSE-KATEX-FONTS).
