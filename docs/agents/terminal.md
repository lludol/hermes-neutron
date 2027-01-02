# The terminal

Read this before you change a terminal, what goes to its shell, or what is drawn of its output.

It is `/api/host-terminal` of Hermes: a real shell with all rights of the user that Hermes runs as. The app draws it in a tab, and knows nothing of what happens in it.

## Who opens it

- Only a click of the user opens a shell: the last item of the menu for a new chat, a place in the dialog after it, “Open terminal” in the dialog about a sign-in, and “New shell” or “Try again” in the tab. Never a message, a link, a command of Hermes, a lost connection or a start of the app. `TerminalView::start` is the one place that asks for a new shell, and nothing else may call it.
- Hermes and its agents can't open, read or write a terminal. The request `terminal.read` stays without an answer, and nothing of a terminal goes to a chat.
- The machine and the profile are chosen before it opens, and the title says both: “Home: Terminal 2 (work)”. The machine is left out if there is only one, and the profile if it is the default one. What a program wants as a title is ignored.
- For a sign-in, the terminal opens empty. The app types nothing, reads nothing of what a login prints, and has no field for a code. The user copies the command with its button and pastes it. The line above that terminal only repeats the notice, and goes with it.
- A terminal gets the cursor only by something that the user does with tabs, by closing the kanban board or the usage, or by leaving the settings with a click of their own (`leave_page` in `src/workspace/rail.rs`), and never because another tab goes by itself, such as one of a chat that was deleted: `may_focus` in `src/tiles.rs`. The user may be typing elsewhere, and the shell would run the rest with Enter.
- A tab with a terminal is never saved: `save_chats` leaves it out, so earlier versions read the files with the arrangement as before.

## The connection

`src/terminal/connection.rs` follows `web_host_terminal_sessions.py` of Hermes 1.1.1.

- A ticket is for one dial and 30 seconds. It goes into the subprotocol, and never into the address, an error or a log. A 404 for the ticket means that this Hermes has no terminal, and the tab says so.
- The first message names the shell with a token. Who has it has the shell, so `Shell` can't be printed, and the token stays in memory. The next message is what Hermes kept of the output. The app takes it in place of what it had, and never answers what programs asked in it, since they got their answers before.
- After a lost connection, the app gets back to the same shell with pauses of 1, 2, 5, 10 and 30 seconds. Hermes keeps it for 15 minutes. If it is gone, the tab says so, and a new one needs a click.
- Each connection has a queue of its own for what the user types. When it ends, what is left in the queue is thrown away and never sent again, and what is typed until the next one goes nowhere. The tab says both.
- `after` and `after_failure` decide what comes after each code: 4410 is the end of the shell, or one that Hermes doesn't have any more, by its reason. 4409 is a shell that is connected elsewhere, 4403 a refusal, 1013 a machine with 16 terminals. All else is a lost connection.
- A size goes out as one message of its own, `ESC [ RESIZE : columns ; rows ]`, at most every 60 ms.
- Closing the tab ends the shell with `action=close`, also if Hermes was still starting it. Closing the app does so for all of them, and waits 3 seconds at most: `end_all`. If that fails, Hermes ends them after 15 minutes.
- If the login or the address of a machine changes, its shells end with the old login, and the tabs say so. The app asks before it saves that, if something may be lost: `ask_to_move` in `src/workspace/closing.rs`. If the machine is removed, the tabs go too.
- `run` counts the shells of a tab. What an earlier one still has to say changes nothing in the tab: `Line::tell`. If it only got started now, it is ended.

## What comes from the machine

- It is only drawn. `Filter` in `src/terminal/screen.rs` lets through what is named there, and leaves out all else: the clipboard (OSC 52), titles, notifications, links with a hidden address (OSC 8), colors that a program sets for the app, and all new keyboard protocols. A new version of `alacritty_terminal` can't add something by itself, since each function has to be written there.
- The answers are fixed forms: the cursor, the size, what the terminal is, modes, and its two own colors. They never have text in them that the program chose.
- `Limiter` in `src/terminal/clean.rs` cuts long OSC and similar texts before the parser, which would keep them in memory.
- An address opens with Ctrl+click (Cmd on macOS) or from the menu, only with `http` or `https`, and exactly as it is drawn. It goes on over lines that the terminal wrapped. If a program ends the lines itself, the app can't know that they belong together, and takes the first one only.
- Nothing that is typed or shown goes into a log, an error or a file.
- Only `alacritty_terminal` 0.26.0 is used, and of it the screen and the parser. Its part that starts processes stays unused. If it panics, the screen begins again and the app goes on. Three of its mistakes are worked around, each with a comment and a test: a view beyond the history, half a wide letter in the first column, and a letter lost at the border of two messages.

## Keys

| Key | In a focused terminal |
|---|---|
| Ctrl+W, Ctrl+B, Ctrl+F, Ctrl+N, Ctrl+C, Tab, Shift+Tab, Shift+F10 | The shell gets them: `KEYS_OF_A_SHELL` in `src/workspace.rs` |
| Ctrl+Shift+W, Ctrl+Shift+N | Close the tab, new chat. They work in the whole app |
| Ctrl+Tab, Ctrl+Shift+Tab | The next tab, and the one before |
| Ctrl+Shift+D | Dictating, which a terminal hasn't. The shell doesn't get it |
| Ctrl+Shift+C, Ctrl+Shift+V, Shift+Insert | Copy, paste, paste |
| Shift+Page Up, Shift+Page Down, Shift+Home, Shift+End | Scroll by a page, or to the first or last line |
| All others | The shell, as `xterm` sends them: `src/terminal/keys.rs` |

- On macOS, the app has the keys with Cmd, also to copy and paste, and the shell gets those with Ctrl.
- Other keys with Ctrl+Shift and a letter never reach the shell, since it couldn't tell them from Ctrl alone.
- This stays so after the shell ended, so that a key doesn't change its meaning while somebody types. Only a tab that never had a shell leaves all keys to the app.
- On Windows, AltGr comes as Ctrl with Alt. GPUI marks such a key with `prefer_character_input`, and what it writes comes as text, so `bytes` sends nothing for it.
- Text comes from `EntityInputHandler`, so dead keys and input methods work. Only finished text goes to the shell.
- A program that asks for the mouse gets it. With Shift, the app does, to select. Without such a program, the wheel scrolls back, or sends arrows if a program has the whole screen. Selecting copies to the primary selection, and the middle button pastes from it.

## Pasting

- Control characters are taken out of the text, so also the sequence that would end a bracketed paste: `pasted` in `src/terminal/clean.rs`.
- A program that knows bracketed paste gets it marked. Otherwise a text with a line break asks first, since each line would run at once. The answer counts only for the shell that was there when it was asked.

## Closing

- The app asks before it closes a terminal only if the user typed something, and the shell doesn't show that it waits for a command. It shows that by turning on bracketed paste, which `bash` 5.1, `zsh` and `fish` do at their prompt and turn off for each command.
- An older shell never says it, so the app asks there each time. The other way round, it can't see jobs in the background, or a program that uses bracketed paste itself without the whole screen, such as some consoles. Asking each time would be worse, since nobody reads such a question any more.
- When the app is closed, a machine is removed, or its address or login changes, this is a part of the one question that there is: `what_shells_end`.

## Staying fast

- Reading and parsing are in the background. The thread that draws only waits for the lock of the screen, which is given back after about 4 ms. So nothing may be read at once that can be long.
- A program can keep back what it draws, to be seen at once (`ESC [ ? 2026 h`). The parser would collect up to 2 MB of it and read all in one go, for many seconds. So `ReadsAll` turns that off: all is read as it comes, and only the last picture stays meanwhile, for 150 ms at most: `next_frame`.
- However much comes, there is one redraw for each frame: `changed` has room for one word. Without anything new, the last picture is used again.
- 5000 lines are kept. Hermes gets slower with the app, so nothing piles up in between.
- A terminal has the font that the user chose for it, or else the one for code, and the size of code: `terminal_font` in `src/theme.rs`. A letter such as an icon of a Nerd Font is drawn alone in its column, so it moves nothing. Many fonts draw such an icon wider than its cell. It goes over a space, and is cut off before a letter. A terminal that isn't seen gets the new number of columns and rows when it is shown.
- `src/terminal/paint.rs` draws runs of letters with the same style, and never one element for each cell. Its letters come from `Letters` in `src/theme.rs`, without ligatures, each in its column.
- The 16 colors come from the set of colors, in both modes: `Theme::ink`. `Theme::letter` makes such a letter lighter or darker if it couldn't be read on what is behind it. The 240 others and true color stay as the program wants them.
