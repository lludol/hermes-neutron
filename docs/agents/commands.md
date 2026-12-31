# Commands with `/`

Read this before you change the list after `/`, what a command does, or how its output or its message looks.

## Which commands there are

- What Hermes has comes from `commands.catalog`, asked each time the list opens, since a skill can be new. Which of its built-in commands work here, and how, is only in `KNOWN` in `src/commands.rs`. A new command of Hermes is left out until somebody puts it there. The user's own commands, those of plugins and the skills are taken as they come.
- What the app can do itself is done by the app, also for a command: a new chat, stop, the model, the title, compressing, the context, the usage, a question on the side and a goal or a loop. Never run two ways for one thing.
- In the one chat of an agent, `/new`, `/reset` and `/clear` compress it, and `/title` isn't there: [agents.md](agents.md).
- `/btw` asks on the side with its text, or opens the card without one: `ask_words_aside` in `src/chat/side.rs`. `/goal` and `/loop` only fill the form, and never start anything: `fill_goal_form` in `src/chat/goal_form.rs`. They are suggested only if Hermes can do it in this chat.
- Left out is what changes a profile, the approvals or the machine, what is only for a terminal or a messenger, and what goes on by itself and costs money. Whoever types one gets a sentence, and it is never sent, neither as a command nor as a message.
- An older Hermes has no `commands.catalog`. Then there is no list, and every text is a message, as it is without an answer.

## The list

- It is the one for `@`: `Suggests` in `src/suggest.rs`. A card that waits for the user closes it, and Enter is never for the card.
- The Enter that chooses only writes. It runs nothing as long as it is held, and neither does the second press of a double one: `Taken` in `src/chat/command.rs`. A name that is typed whole runs at once.
- A path is a message. Any other text that begins with a slash is never sent as one, since Hermes runs what comes with `prompt.submit` as a command too: `/usage reset` would use up a reset. A mistake, or words that the command doesn't take, say so and stay in the box: `Verdict` in `src/commands.rs`.
- A text that takes the place of an earlier message never runs as a command, whatever the app knows of the commands: a change of the last or a waiting message, “Send as new”, “Retry” and “Restore checkpoint”. It stays where it is, with the reason, and Hermes is asked to forget or change nothing before that is decided: `why_no_message` in `src/commands.rs`. It looks behind the lines that name files, as Hermes does. A path goes out.

## Running

- `slash.exec` goes out once for each Enter. For a command with output, it has a connection of its own (`Line`), since Hermes answers nothing else there meanwhile. After a lost answer the app says that the command may have run, and puts it back into the box, behind what was typed since. It never asks again by itself.
- What is typed goes to no log and no error, since it can have a secret in it. An error has only the name.
- While Hermes works, only what doesn't touch the turn runs. A skill waits in the queue. All others say that they can't run now, and stay in the box.
- Output is a result in the chat (`Transcript::add_output`), as that of `/bg`: a line with the command, and the text below it. It comes after a reply that is being written. Hermes doesn't store it, so it is gone with the app.

## Commands that become a message

- A command is never a reply, since Hermes would get the reply with its long text. With a begun reply, such a command, and `/btw`, stay in the box with the reason. All other commands run, and leave the reply for the next message. A command and its output have no “Reply”: `is_of_command` in `src/transcript.rs`.
- For a skill, `/plan`, `/learn` and `/init`, Hermes answers with a long text, which the app sends as a message. The chat always shows what the user typed: `Item::Said`. Hermes says the short form only for a skill that is stored, so `src/transcript/prompted.rs` finds it for the others and for the queue. A text that isn't exactly in that form stays whole, since what a person wrote is never hidden.
- Files are named after the long text, and not before it as in other messages. Hermes knows a skill only by the start of the text.
- Such a message can't be edited, pushed or sent again, since the app doesn't have its long text any more. So the card of a failed turn has “Continue” in the place of “Retry”.
