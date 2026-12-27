# hermes-neutron

A small, fast, native desktop client for [Hermes Agent](https://github.com/NousResearch/hermes-agent). A neutron is what you get without the electron.

This is an unofficial client. It is not made or endorsed by Nous Research.

| Light | Dark |
|---|---|
| ![The app in light mode](screenshots/light.png) | ![The app in dark mode](screenshots/dark.png) |

## Why

Because I am pissed off by slow and buggy Electron web apps.

And because I use maybe 10% of the features of the Hermes desktop app. I don't need the other 90%, and I don't want to pay for them with lag and bugs.

So this is the 10% that I use, with no browser inside. It is written in Rust with [GPUI](https://github.com/zed-industries/gpui), the UI framework of the Zed editor, which draws on the GPU.

## What it can do

| | Works | Planned |
|---|---|---|
| **Chats** | Write, queue, edit and retry messages, bring back earlier ones with Up, change the last waiting message, push the first one into the running work, see at once what you write in another app, send and get files, with one copy of each, `@` suggests the files and folders where the chat works, search, pin, archive, projects, tags, several chats side by side, switch the model, see and stop subagents and background commands, save a chat as a Markdown file, follow the to-do list of Hermes live, see how full the context of a chat is and what fills it, and compress it, answer questions and permissions, cards for limits, shared read state | Commands with `/`, voice |
| **Inbox** | The results of routines from all machines, with a desktop notification for new ones. Mark all as read, and delete one result or all that you read | |
| **Groups** | Talk with agents of several machines, `@`, permissions, make, rename and delete a group | Change the agents, shared notes, search |
| **Routines** | Make, change, run, stop, pause and delete them, see earlier runs | Templates, model and skills |
| **Your computer** | Commands and the screen, only after you allow it | |
| **Usage** | A page of its own, across the window beside the icons, with cards for the tokens of this month or the last 7, 14, 30, 60 or 90 days, and what they would have cost at API prices, by day, model and profile, from all machines, also for one provider alone. A chart shows the price or the tokens of each day, divided by profile. What you really spent at OpenRouter, and the credits that are left. How much of your plans is used and when that resets, on this page and below the message box | |
| **Settings** | Four pages with a menu beside them: machines, chats, appearance and this computer. Several machines, the default model of each profile, three sets of colors, light and dark mode, fonts and text size, how long opened files are kept. A notice when Hermes can't renew the sign-in of Anthropic, OpenAI Codex or Nous any more, with the command that renews it (needs Hermes 1.1.0) | |

## Roadmap

What comes next, more or less in this order. The names of the API are from Hermes 1.1.0, and from 1.1.1 where it says so.

<details>
<summary>All planned features</summary>

#### 1. A quick question on the side

- Ask something about the chat while Hermes works, without disturbing it (`prompt.btw`, event `btw.complete`). Checked in Hermes 1.1.1:
  - It knows the conversation, but can't use tools. It takes files (`attachments`), which older versions refuse.
  - It uses the plan, so it is only sent by a click or a key.
  - Neither the question nor the answer is stored in the chat. Say so, and make the answer easy to copy.

#### 2. Ask before a group message is lost

- If a group message still can't be saved when the app closes, it is lost. Ask before closing, as while a message is being sent.

#### 3. Groups: change members

- Today this works only in the official app (`groups.members.update`).

#### 4. More for sending messages

For each, look at the official desktop app for the small things that the API doesn't show, such as shortcuts.

- Commands: typing `/` suggests them (`commands.catalog`, `complete.slash`). Not now, but this is decided:
  - It is the same list as for `@`, with the commands first and then the skills. The Enter that chooses only writes the command, and a second one runs it.
  - What the app can do already, such as a new chat, stop, the model, the title and compressing, uses that. The others go through `slash.exec` or `command.dispatch`.
  - A skill starts a turn, and the chat shows its short text (`display`), not what it expands to.
  - Commands that change the machine, such as an update or a restart, and those for a terminal or a messenger are left out.
  - A text that only begins with `/`, such as a path, is still a normal message.
- Reply to one message (`reply_to` of `prompt.submit`). First find out what Hermes does with it.
- See what `session.redirect` (stop and go on with the message) does differently from pushing a message into the running turn, and offer it only if it helps.

#### 5. Undo for a routine

- Hermes 1.1.0 saves a routine that was clearly asked for without a question. Show that in the chat, with an Undo.

#### 6. What is missing in the pages we have

Found by comparing the API of Hermes 1.1.0 with the app, by name only. Check first whether a part is there already.

Routines:

- Start from a template (`/api/cron/blueprints`).
- Change the model and the skills of a routine.

Chats:

- Follow what a subagent does live, and send it a correction (`subagent.tail`, `subagent.steer`).
- Goals and loops, with which Hermes goes on by itself (`session.control`, event `session.control.update`). They cost money, so show clearly that one runs, and how to stop it.
- Voice: dictate a message, and have an answer read aloud (`voice.*`).
- Clean up empty and old chats at once (`/api/sessions/empty`, `/api/sessions/prune`), with a question that says how many.

Groups:

- A purpose and shared notes that all agents see (`groups.context`).
- Search in a group.

#### Later

- Sign in to Nous and OpenAI Codex within the app, with a device code (`/api/providers/oauth/{id}/start`, `/api/providers/oauth/{id}/poll/{session}`). Hermes doesn't let other apps do that for Anthropic.
- Delete the copies in `vendor/` when a release of GPUI uses the first Wayland seat ([zed-industries/gpui#205](https://github.com/zed-industries/gpui/issues/205)) and doesn't read all fonts at the start ([zed-industries/gpui#92](https://github.com/zed-industries/gpui/issues/92)), see [`vendor/README.md`](vendor/README.md).
- After a new Hermes, check whether 1 % of a limit of Anthropic still arrives as 100 (`_usage_windows` in `agent/account_usage.py`). If not, delete `trusted` in `src/limits.rs`.
- After a new Hermes, check whether it sends the weekly limit of Fable (`weekly_scoped` in the answer of Anthropic), which it leaves out in 1.1.0. The line would show it by itself.

#### Not planned

Left out on purpose for now, as of Hermes 1.1.1, so that nobody has to look again. The app stays small without them, and the official app or Hermes itself can do them.

Decided against:

- A task in the background (`prompt.background`): the API has no way to stop one, and it seems that nobody is asked when it needs a permission. A new chat does the same and has both. The app still shows the result of one that was started elsewhere.
- The next message, suggested in the empty box (event `prompt.suggestion`): Hermes makes one more request to the model after most replies for it.
- Branching a chat, and undoing changes of files (`session.branch`, `rollback.*`).

Whole areas that the app doesn't have, compared by the names in the API only:

| Area | In the API |
|---|---|
| Skills and tools | `skills.*`, `tools.*`, `toolsets.list` |
| Plugins | `plugins.*` |
| Connected apps and MCP servers | `connectors.*`, `mcp.*` |
| API keys and saved passwords | `model.save_key`, `vault.*` (the app only answers when Hermes asks for one) |
| Making and changing profiles | `profiles.*` |
| Memory, and what Hermes learned | `learning.*` |
| Messengers and webhooks | event `platforms.changed`, and pages of the official app |
| Browser preview | `preview.*`, `browser.manage` |
| Terminal | `terminal.*`, `shell.exec` |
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
| `PATCH /api/sessions/{id}` | Renaming, pinning, archiving and restoring a chat, moving it to a project, and marking it as read or unread |
| `DELETE /api/sessions/{id}` | Deleting a chat |
| `GET /api/sessions` | Whether you replied to results of routines, before the app asks to delete them |
| `POST /api/sessions/bulk-delete` | Deleting results in the inbox. One call without any chats asks after connecting whether Hermes has it, and deletes nothing |
| `POST /api/chat/image-upload` | Sending images |
| `GET`, `POST`, `PUT` and `DELETE /api/cron/jobs…`, `GET /api/cron/delivery-targets` | Your routines (cron jobs) and their runs: showing, making, changing, running, stopping, pausing and deleting them, and whether a new result failed, for its notification |
| `GET /api/analytics/models`, `GET /api/analytics/usage` | The page of the usage: tokens, chats and API prices by model and by day, for each profile. Only asked while the page is open, apart from one question after connecting, whether Hermes has it |
| `GET /api/model/options`, `POST /api/model/set` | Showing and choosing the default model of each profile, and how much of its plans is used (`usage`, `plan_usage`). The page of the usage takes the names of the providers from it too |
| `GET /api/credentials/pool` | Which old sign-in for Anthropic a new one replaces, for the command that the app shows. Only asked when you open “How to renew”, and after “Check again” if it still doesn't work. Only the ids are kept |
| `GET /api/fs/download` | Showing, opening and saving the files that Hermes sends |
| `GET /api/plugins/chat-tags/tags` | Tags, with the plugin [Chat Tags](https://github.com/lludol/hermes-chat-tags) |

| WebSocket | For |
|---|---|
| `session.create`, `prompt.submit` | Starting a chat and sending messages |
| `session.resume`, `session.transcript`, `session.events.since` | Reading a chat and following it live, with the to-do list of Hermes (`todo_state`, events `todo.updated` and `tool.complete`) and the messages of other apps (`user_text` and `user_attachment_refs` of the event `message.start`, since Hermes 1.1.1) |
| `session.active_list` | Showing where Hermes works or waits for you |
| `complete.path` | Suggesting the files and folders of the chat's folder after `@`, on the machine of Hermes. A new chat has none before its first message |
| `subagent.roster`, `subagent.list`, `process.list` | Showing where subagents and background commands go on |
| `subagent.interrupt`, `process.kill` | Stopping one of them |
| `cli.exec` | Only `hermes -p PROFILE usage --provider openrouter --json`: what was spent at OpenRouter. Only while the page of the usage is open, for profiles that have OpenRouter, and at most every 5 minutes or after “Refresh” |
| `projects.list` | The projects, and where a new chat in one starts |
| `inbox.list`, `inbox.read` | The inbox with the results of your routines (cron jobs), and marking them as read or unread |
| `groups.capabilities`, `groups.list_all`, `groups.list`, `groups.state`, `groups.log` | Showing your group chats, and following them |
| `groups.create`, `groups.disband`, `groups.peer.*` | Making a group, also with agents of several machines, and taking it back if that fails |
| `groups.rename`, `groups.disband` | Renaming and deleting a group |
| `groups.send`, `groups.stop`, `groups.continue`, `groups.approve`, `groups.retry`, `groups.attachment.*` | Talking with a group |
| `prompt.history.list`, `prompt.history.add` | Bringing back earlier messages with Up and Down in an empty message box. The history belongs to a profile, is shared with the other apps of Hermes, and only its owner gets it. The app keeps it in memory only |
| `session.interrupt` | Stopping Hermes |
| `session.export` | Saving a chat as a Markdown file, with the keys and passwords that Hermes recognizes hidden |
| `prompt.cancel`, `prompt.resume_queue` | The queue of messages |
| `prompt.steer_queued` | Pushing the first message of the queue into the running turn |
| `prompt.replace_queued` | Changing the text of the last message of the queue |
| `prompt.resolve_unknown` | Going on after an answer that Hermes may not have finished |
| `provider.auth.status`, `provider.auth.refresh` | Saying when the sign-in of a provider stopped working, with the event `provider.auth.changed`, and checking it again after you renewed it. The app only shows the command for that, and never runs it |
| `model.options`, `session.mutate` | Changing the model of a chat |
| `session.mutate` | Editing your last message, or sending it again |
| `session.context_breakdown`, event `session.usage` | How full the context of a chat is, and what fills it. The first one is asked while its popup is open, and once in the background if the number isn't known |
| `session.mutate` | Compressing a chat, only after a click on “Compress now”. This has a connection of its own, since Hermes answers nothing else on it meanwhile |
| `approval.respond`, `clarify.respond` | Permissions, new routines that Hermes suggests, and questions |
| `sudo`, `secret`, `vault.*` | Passwords that Hermes asks for, which are never saved or logged |
| `client.capabilities`, `device.*` | Telling Hermes about your computer, and its commands and screen, see below |

</details>

## Group chats

In a group, you talk with two to six agents, and they see what the others say. This needs a Hermes with groups, such as 1.0.8. The page of the groups is only there if one of your machines knows them.

- Every agent that is asked answers, and each answer costs money. The line below your message says who will be asked at first, and these agents can ask others. Type `@` and choose an agent, such as `@work`, to ask only this one.
- The agents can be on different machines, if all of these are connected in the app when you make the group. One machine keeps the group and asks the others, so it must be able to reach them, and they need a public address and their API server for that. If a part of this fails, the app takes back what is there already.
- For each agent of another machine, that machine gives the one with the group a permission to ask it. The app hands it over and keeps it nowhere. It works for a day, and the machines renew it for up to 30 days. The app renews it too when you write.
- Agents in a group can't use your computer.
- To rename or delete a group, right-click it, or use the button beside its tab. Only the machine that keeps the group can do that, so it must be connected.
- A deleted group is gone for you and all its agents, and can't be brought back. Agents that still work are stopped first, and the permissions to ask agents of other machines are taken back. If one of these machines can't be reached, the group stays, and you can try again later. Hermes keeps a hidden copy for up to 90 days before it erases it.
- To change the agents of a group, you still need the official app.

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

The first launch asks for the address, username and password of a machine that runs Hermes. The gear at the bottom left opens the settings later, to add, edit or remove machines.

Only gateways that you host yourself, with a username and a password, work for now. The address must use https, except on this computer.

## Where things are kept

- **Passwords** are in the keyring of the OS only: the Secret Service on Linux (GNOME Keyring, KWallet or KeePassXC), the Keychain on macOS, and the Credential Manager on Windows. Without a keyring, the app says so and saves no password.
- **Machines**, without their passwords, are in `~/.config/hermes-neutron/machines.json`.
- **Favorite models** are in `~/.config/hermes-neutron/favorite-models.json`.
- **Files that you open** are copied to `~/.cache/hermes-neutron/files`. A copy is deleted when you didn't open it for 30 days, or 7 or 90 if you choose that in the settings, and when you archive or delete the last chat that shows the file. “Clear now” in the settings deletes all of them. A copy that you edited is only deleted there, and only if you say so.
- **Files that you save** go to the folder `Hermes` in your downloads. The copy moves there if there is one, and the app never deletes anything there. A chat that you save as a file goes where you say.
- **Which files you opened or saved**, and which chats show them, is in `~/.local/state/hermes-neutron/files.json`.
- **When you last saw which chat** is in `~/.local/state/hermes-neutron/seen.json`. Hermes is told which chats you read, so that its other apps know it too.
- **When you last saw which group** is in `seen-groups.json` in the same folder. A message to a group that wasn't sent or may not have arrived, and groups of several machines that aren't complete yet, are in `groups.json` there, until that is settled. When you renamed a group is there too, so that a new name doesn't count as news.
- **A message that you change or send again** is in `resends.json` and the folder `resends` there, with its files, until Hermes has it.
- **Colors, light or dark mode, fonts, text size**, whether steps are shown, whether Hermes may ask for your computer and what a notification of a new result says are in `~/.config/hermes-neutron/preferences.json`.
- **Open chats, groups and routines** (their ids and titles), the width of the sidebar, which projects are open and which profiles are hidden are in `~/.local/state/hermes-neutron`.
- **Which notices about a sign-in you dismissed** is in `dismissed-sign-ins.json` in the same folder.
- **The id of your computer**, which Hermes knows it by, is in `~/.local/state/hermes-neutron/device-id`. It is random, and allows nothing.

`cargo test` runs the tests, which need no gateway. Only Linux is tested, also on GitHub for each pull request. Dependencies are only updated to versions that are at least a week old: `.cargo/config.toml`.

## License

[MIT](LICENSE). The icons in `assets` are, except for the one of the app itself, from [Lucide](https://lucide.dev), under [their own license](assets/LICENSE-LUCIDE).
