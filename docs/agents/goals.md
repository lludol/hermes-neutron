# Goals and loops

Read this before you change what starts, shows, pauses or ends a goal or a loop.

With a goal, Hermes goes on turn after turn until another model says that it is reached. With a loop, it does the same again after each pause. Both go on without the user, cost money with each turn, and run on the machine of Hermes, also while this app is closed. A heartbeat is an older loop without a limit. The app shows, pauses and ends one, but never starts one.

- Whenever a chat has one, also one from another app, its line is above the message box, with how far it is, Pause and Stop: `goal_lines` in `src/chat/goal.rs`. No other part of a tile takes its place.
- Only the click on “Start” in the form makes one, once, and it always has a limit of its own. The form is in the menu of a tab, and opens with `/goal` and `/loop` too, which only fill in their text, before what is in it already. It is there only if Hermes answers `session.control.read`, and not while the chat has one already. What is typed there counts as unsent, so the app asks before it closes.
- Hermes gives a goal 250 turns, and takes another limit only afterwards. So the app makes the goal, sets the limit, reads both again, and only then sends the first message. If one of these is unclear, it takes the goal back: `make` in `src/chat/goal_form.rs`. Never send the message sooner.
- Hermes takes some words in the text for orders, such as `pause` or `--until`, also with a long dash. A goal goes after `--`, and `Start::problem` refuses the others.
- To resume a goal, Hermes returns a text with a token, and the app sends both, once. The token makes Hermes drop it if the goal changed meanwhile. A goal is only resumed while Hermes does nothing in the chat.
- Pause lets the turn finish. Stop also ends the turn. For a goal, that is each one, since each counts for it, also an answer to the user, and the tooltip says so. For a loop, it is only a run, as the queue of Hermes names it (`Transcript::is_run`), since a run can wait behind an answer to the user. Both work at once, without a question. The stop button of the message box ends the turn and pauses the goal, so that no other turn begins (`hold_queue` in `stop`).
- Hermes takes the end of a loop that is over for the end of the heartbeat, so `Owns::can_end` is asked before.
- While one is being made, the chat counts as sending (`is_starting`), so the app asks before it closes.
- What Hermes says in `control` counts, and never the text of an answer or what was clicked. After an unclear answer, the app reads it, and sends nothing again.
- A failed or stopped turn isn't looked at by the other model. Then the goal is on, but nothing runs. The app can't tell that from a check that takes long, so the line only says that no turn runs, and never that none will. While subagents work, Hermes holds the goal and then goes on by itself, and the line says that.
- Between two turns, Hermes checks the goal. The chat counts as working then, for two minutes at most: `PATIENCE`. There is one notification, at the end of the goal, and not one for each turn.
- A turn of a goal or a loop is one line in the chat, such as “Run 2 of the loop”, and never a message of a person. Only the name of the message says it (`goal::is_own_turn`), never its words, since anybody can write those.
- When the next run comes isn't shown, since the clock of the machine can differ.
