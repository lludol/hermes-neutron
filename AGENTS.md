# Working on hermes-neutron

A small and fast desktop client for Hermes, in Rust with GPUI. It exists because the official app is slow and does far more than its user needs. So a new feature has to earn its place: when in doubt, leave it out, or put it behind a right-click or in the settings.

## Checks

Run these before you call something done:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`tests/style.rs` and the tests in `src/theme.rs` enforce the rules that can be measured. If one fails, change your code and not the test. A new color, corner or text size needs a reason that holds for the whole app, and then goes into `src/theme.rs` and into this file, or into `docs/agents/colors.md` for a color.

What can panic or end the app isn't allowed outside of tests, nor is writing to a terminal: `[lints.clippy]` in `Cargo.toml`. A lint is not silenced to get a change through. An exception is an `#[expect(.., reason = "..")]` at the one place that needs it, and its reason says why the rule is wrong there. `vendor/` keeps its own rules.

Code that cuts text at a position has a test with random text, from `src/random.rs`: nothing panics, and nothing of the text is lost where that should hold. What such a test finds becomes a plain test too.

GitHub also looks for known security problems in the dependencies, with `deny.toml`, in the job `advisories`. A problem is never ignored there to get a change through. `.cargo/config.toml` says how a fix comes in before it is a week old.

After a change that can be seen, look at it in the running app: light and dark mode, a narrow list, a narrow tile, a long title, and the loading, empty and error states. Compare it with what is next to it.

When a feature is done, add it to the table "What it can do" of the README, correct the comparison with the official app below it, and delete it from the roadmap there, in the same pull request.

If the app looks different after your change, run `screenshots/take.sh`, which makes the two pictures of the README again with a fake Hermes. Keep it at these two, and look at them before you commit.

Don't try things out on somebody's real Hermes. Messages cost money, and a deleted chat is gone.

## The parts of the app

The rules of a part are in a file of its own. Read it before you change something there, and write new rules there. If a file of the code is in two rows, read both.

| Files | Read before | It is about |
|---|---|---|
| `src/theme.rs`, `src/highlight.rs` | [colors.md](docs/agents/colors.md) | a set of colors, what a color is for, or the look of GPUI Kit's widgets |
| `src/drawings.rs`, `src/drawings/` | [drawings.md](docs/agents/drawings.md) | diagrams, formulas and note boxes in an answer |
| `src/transcript.rs`, `src/transcript/`, `src/joined.rs`, `src/quote.rs`, `src/chat/entry.rs`, `src/chat/boxed.rs`, `src/chat/pieces.rs`, `src/chat/read.rs`, `src/chat/doubt.rs`, `src/chat/reply.rs`, `src/chat/queue.rs`, `src/chat/waiting.rs`, `src/todo.rs`, `src/chat/todo.rs`, `src/find.rs`, `src/chat/find.rs`, `src/room/find.rs`, `src/workspace/renew.rs`, `src/kanban.rs`, `src/kanban/`, `src/chat/kanban.rs`, `src/chat/worker.rs`, `src/chat/task_answer.rs`, `src/workspace/tasks.rs`, `src/drafts.rs`, `src/warnings.rs`, `src/chat/warning.rs` | [messages.md](docs/agents/messages.md) | what the chat shows for a message or a notice, also about a task on the kanban board, the chat of its worker, the queue, a reply to one message, the to-do list, a warning of Hermes, or the search in a chat or group |
| `src/chat/cards.rs`, `src/chat/prompt.rs`, `src/chat/answer.rs`, `src/chat/guard.rs`, `src/chat/space.rs`, `src/chat/connection.rs`, `src/transcript/prompt.rs`, `src/transcript/connection.rs`, `src/secret.rs`, `src/effect.rs` | [cards.md](docs/agents/cards.md) | a card above the message box, an answer to Hermes, or who gets how much of a low tile |
| `src/failure.rs`, `src/chat/send.rs`, `src/chat/retry.rs`, `src/chat/rewrite.rs`, `src/chat/resend.rs`, `src/chat/run.rs`, `src/transcript/stored.rs`, `src/sidebar/unsent.rs`, `src/workspace/closing.rs` | [failed-turns.md](docs/agents/failed-turns.md) | the card of a failed turn, how a message is sent, changed or sent again, or what becomes of one that Hermes may not have |
| `src/sidebar.rs`, `src/sidebar/`, `src/seen.rs`, `src/projects.rs` | [list.md](docs/agents/list.md) | the list of chats, its menus, projects, or what counts as read |
| `src/agents.rs`, `src/agents/`, `src/dm.rs`, `src/chat/dm.rs`, `src/transcript/dm.rs`, `src/sidebar/permanent.rs`, `src/workspace/agents.rs`, `src/workspace/start_over.rs` | [agents.md](docs/agents/agents.md) | the page of the agents, their one permanent chat, the pinned photos, or what agents write to each other |
| `src/inbox.rs`, `src/inbox/`, `src/workspace/rail.rs`, `src/workspace/announce.rs` | [inbox.md](docs/agents/inbox.md) | the rail, the inbox, notifications, or what deletes results |
| `src/routine.rs`, `src/routine/`, `src/routines.rs`, `src/routines/`, `src/chat/run.rs`, `src/chat/saved.rs`, `src/chat/schedule.rs`, `src/transcript/routine.rs`, `src/workspace/routines.rs` | [routines.md](docs/agents/routines.md) | routines, their runs, their form or their schedules |
| `src/board.rs`, `src/board/`, `src/workspace/board.rs`, `src/kanban.rs`, `src/kanban/`, `src/chat/kanban.rs`, `src/chat/task_answer.rs` | [board.md](docs/agents/board.md) | the kanban board, or the details of a task and the answer to it, which the chat shows too |
| `src/today.rs`, `src/today/`, `src/workspace/today.rs`, `src/board/viewers.rs`, `src/board/known.rs`, `src/kanban/facts.rs` | [today.md](docs/agents/today.md) | the tab “Today” beside a chat, with what needs the user, what runs and what got done |
| `src/usage.rs`, `src/usage/`, `src/workspace/usage.rs`, `src/tiles/pages.rs`, `src/workspace/pages.rs`, `src/page.rs` | [usage.md](docs/agents/usage.md) | the usage, or where it and the kanban board open as tabs, and their full width |
| `src/settings.rs`, `src/settings/`, `src/page.rs` | [settings.md](docs/agents/settings.md) | the settings, or their pages |
| `src/limits.rs`, `src/chat/limits.rs`, `src/usage/plans.rs` | [limits.md](docs/agents/limits.md) | the limits of a plan, also in the usage |
| `src/steps.rs`, `src/chat/follow.rs`, `src/work.rs`, `src/chat/background.rs` | [subagents.md](docs/agents/subagents.md) | what runs in the background, or following and correcting a subagent |
| `src/context.rs`, `src/chat/context.rs`, `src/chat/limits.rs` | [context.md](docs/agents/context.md) | how full the context of a chat is, or compressing a chat |
| `src/side.rs`, `src/chat/side.rs` | [side.md](docs/agents/side.md) | questions on the side, while Hermes works |
| `src/goal.rs`, `src/chat/goal.rs`, `src/chat/goal_form.rs` | [goals.md](docs/agents/goals.md) | goals and loops, with which Hermes goes on by itself, or how they start and end |
| `src/sign_ins.rs`, `src/sign_ins/`, `src/chat/sign_in.rs`, `src/workspace/sign_ins.rs` | [sign-ins.md](docs/agents/sign-ins.md) | what the app says about the sign-in of a provider, or how it is renewed |
| `src/groups.rs`, `src/groups/`, `src/room.rs`, `src/room/`, `src/workspace/rooms.rs`, `src/store.rs` | [groups.md](docs/agents/groups.md) | groups, their agents, or the files with the arrangement of the tabs |
| `src/commands.rs`, `src/chat/command.rs`, `src/transcript/prompted.rs`, `src/suggest.rs` | [commands.md](docs/agents/commands.md) | the list after `/`, what a command does, or how its output or its message looks |
| `src/files.rs`, `src/files/`, `src/refs.rs`, `src/suggest.rs`, `src/attachment.rs`, `src/chat/files_at.rs`, `src/room/files.rs`, `src/settings/opened.rs` | [files.md](docs/agents/files.md) | files in messages, or what is opened, saved or deleted on this computer |
| `src/voice.rs`, `src/voice/`, `src/chat/voice.rs`, `src/room/voice.rs` | [voice.md](docs/agents/voice.md) | the microphone, dictating, or reading an answer aloud |
| `src/terminal.rs`, `src/terminal/`, `src/workspace/terminals.rs` | [terminal.md](docs/agents/terminal.md) | the terminal on the machine of Hermes, its keys, or which keys the app keeps |
| `src/device.rs`, `src/screen.rs`, `src/shell.rs`, `src/chat/access.rs`, `src/workspace/closing.rs` | [computer.md](docs/agents/computer.md) | anything that Hermes can do on the user's computer |

`src/chat.rs`, `src/workspace.rs` and `src/tiles.rs` belong to several parts, so go by what you change in them.

## What holds for all parts

- What the user wrote is always in exactly one place, and never lost. If Hermes is asked to forget something, it is on the disk before.
- What costs money goes out once for each click, and never again by itself, also after a lost answer. Then the app says that it may have arrived. The app asks again only where Hermes takes the same id once: `src/chat/waiting.rs`.
- Hermes is asked when it says that something changed, and not from time to time. Exceptions are named in their part.
- What isn't known is missing, and never 0 or a guess.
- An id has a type of its own, so that a chat can't stand in the place of its profile: `src/ids.rs`. A text becomes an id where it comes in, such as in an answer of Hermes or a new `uuid`, and never at a call to make it fit.
- What deletes has one place in the code. If the user deletes something, the app asks first, looks once more, and deletes only what the question counted.

## How the app looks

Before you draw something new, find the thing in the app that is most like it, and use the same code. Two things that do the same look the same.

### Colors

- Take every color from `Theme::of(cx)` in `src/theme.rs`. No hex values anywhere else.
- The user chooses the set of colors (`Palette`) and whether the app is light or dark (`Mode`), and both change while it runs. So never ask the window or the system for the appearance, and keep no color outside of drawing, or renew it with `observe_global::<Theme>`. An open menu isn't built again, so its items ask for their colors when they are drawn.
- `text` is for what the user reads, `muted` for what goes with it, `accent` for what is active or running, `success`, `warning` and `error` only for these meanings.
- `background` is behind the chat, `panel` behind the list, bars and boxes, `raised` behind the user's messages and code, `hover` under the pointer.

### Corners

- `rounded_sm`: what is inside of something else, such as badges and code in a box.
- `rounded_md`: everything else, such as boxes, rows, messages and pictures.
- Menus and dialogs float, and keep the corners of GPUI Kit.
- Dots, the photo of an agent (`face` in `src/theme.rs`), and the ends of a small bar (`bar`), are round.

### Text

- `text_sm` is the normal size and is already set. `text_xs` is for details: times, badges, tools, hints. `text_xl` is for the title of a page or dialog, and for the sums of the usage. The one number that a page is about is larger: `main_number` in `src/theme.rs`.
- The user chooses the fonts and the size. So code has the font `cx.theme().mono_font_family`, and all sizes are in `rems` or in steps like `gap_2`, never in pixels, or they don't grow with the text.
- Markdown has the style `theme.markdown(..)`.
- Titles are `SEMIBOLD`. The name of a profile before a title is too. `main_number` is too. The name in a tool row is `MEDIUM`, and so are the numbers of the status line below the message box. Nothing else is bold.
- Text that may not fit is cut off with `truncate` and shown whole in a tooltip. The name of a file in its row is cut in the middle, so that its ending stays: `file_name` in `src/theme.rs`.
- Times and days are written by `src/ago.rs` only, so that they have the same words everywhere: “Tomorrow at 09:00”, “in 5m”.
- Plain text that can be selected is `selectable()`, so that it is marked and copied in its place between the replies. A selection stays in the tab where it began: `Tab::view` in `src/tiles.rs`.

### Space

- Steps are 4, 8, 12, 16, 20 and 24 pixels. Between things in a row: `gap_2`. Between parts of a box: `gap_3`. In a box: `p_3`.
- Things below each other start and end at the same place. In the list, rows and the search box have 8 pixels around them, and their content starts at 16.
- An icon before a line of text goes into `icon_slot()`, so that the texts line up. Any other sign beside a text goes into `beside_text()`. Both put it at the height of the letters, which stand lower than the middle of their line.
- A line at the edge of a bar is a child at that edge, and not a border, which would take space and move the text.
- A row that changes while the user looks at it, such as one of a download, keeps its height.
- The bars at the top are all `BAR_HEIGHT` high, and form one line.
- The chat keeps to `column()`.

### Signs

- A round dot (`status_dot`) is a status, and a square one (`profile_dot`) is a profile.
- Only a tag is a badge, and a row has one at most. A profile is its name in its color, or a square dot where there is no space for the name. If there are several machines, their names are before it in `faint`. Each of the two has its own column.
- `loader()` means that Hermes, its subagents or the app are working: 12 in a line, 16 in an empty area. A bell means that the user has to do something. Never show a loader while the app waits for the user.
- `terminal_icon()` and “Running” mean that only commands still run in the background, and Hermes does nothing. Such a command can be a server that runs forever, so the sign never moves, and a dot for something new comes before it. In `muted` and without that word, the icon is a terminal of the user.

### Buttons and questions

- One `primary` button at most in a box, for what the user most likely wants. The others are `outline`, and those in a toolbar are `ghost`.
- Buttons are `small`, and `xsmall` in a line of `text_xs`. A button that has only an icon has a tooltip.
- A button with a menu has what the menu is for in its id, never only its place. GPUI Kit keeps an open menu by the id, and it would stay for another chat or project.
- To refuse or cancel never stands between two ways to agree.
- What can't be undone asks first, with `ask::confirm`. Only its own button agrees: GPUI Kit calls `on_ok` for any Enter that no button took. For a name, there is `ask::name`. What only explains something, with its own buttons, is opened with `ask::show`. What can be undone happens at once, without a question and without a message.
- A question can have one more thing to tick (`ask::confirm_with`), if without it less is lost. It is never ticked at first.
- What takes long shows how far it is, says how long it still takes only if that is known, and can be cancelled. Below half a second, only a loader shows. Nothing is left of what was cancelled. All files that the user opens or saves go through `Copies`, or `save_new` if they aren't from Hermes.
- Errors say what didn't work and what to do, next to where it happened. What the user wrote is never lost.
- Labels are short and in plain words: a verb for a button, no exclamation marks.

### Shortcuts

- They are all in `workspace::bind_keys`. They work wherever the cursor is, but not behind a dialog. A terminal takes some of them for its shell, and each of these that closes or opens something has a second key that works everywhere: `docs/agents/terminal.md`.
- Up and Down in the message box are not among them. They bring back earlier messages only if the box is empty, or has one of them unchanged with the cursor at its end: `src/chat/recall.rs`. Only what the user typed, and Hermes took, goes into that history: never an answer, a secret or a text of the app. It stays in memory: `src/history.rs`.

## Files

- Only one copy of the app uses a state folder, since each writes whole files from what it has in memory. `store::is_alone` takes a lock before anything is read, which ends with the app, also after a crash. A second copy only says that the app is open: `src/second.rs`.
- What can't be read of `groups.json`, `resends.json`, `drafts.json` and `files.json` is kept in a file with `-unread` in its name, before anything is saved, and the rest is read entry by entry. As long as there is such a file for `files.json`, a copy without a record counts as edited, so that nothing more is deleted: `kind` in `src/files/clean.rs`.

## How it stays fast

- Never block the UI thread. Requests, files and images go to `cx.background_spawn`.
- A request that can take Hermes long, such as those for the usage, the limits and the old sign-ins, goes to `Session::aside` instead: two threads for each machine and kind (`src/aside.rs`). `cx.background_spawn` has only as many places as there are processors, and the chats need them. What nobody waits for any more isn't started.
- Don't use GPUI Kit's `Spinner` or `ShimmerText`, which draw their view again for every frame. Use `loader()`.
- On Linux, the fonts come from the index of fontconfig, in the changed copy of `cosmic-text`. Never read all font files: there can be thousands, and after a boot that takes seconds. So take them from `cosmic_text::FontSystem`, and not from `load_system_fonts`.
- Lists draw only the rows that can be seen (`uniform_list`, `MessageScroller`).
- The list and the messages are cached views. Call `cx.notify` on the view that changed, and only when something did change.

## Connection

- Hermes takes messages, files and answers only for a chat that this connection follows, and has one subscription for each. So nothing but `Subscription` in `src/gateway.rs` ends one, once no part of the app needs it and no question for one is on its way.
- A chat takes events only while it has a connection. A closed one gets none after a reconnect, and reads all again when it is opened, unless an answer on the side can still come: `side.md`.
- The clock of a machine can differ from the one of this computer. So compare the times of its chats only with each other, never with `now()`.

## Security

- No chat gets access to the computer without a click. Read `docs/agents/computer.md` before you touch it.
- Passwords are only in the keyring of the system. Never write one to a file, a log or an error, and neither the address of the socket, which has a ticket in it.
- What the user types because Hermes asks for a secret stays in `src/secret.rs`, goes out with `Gateway::respond`, and is forgotten.
- Only HTTPS, except for this computer.
- This repository is public: no real addresses, names, chats or logins in code, tests, pictures or commits.
