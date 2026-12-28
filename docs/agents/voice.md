# Dictating and reading aloud

Read this before you change anything about the microphone, or about what is read aloud.

Hermes turns speech into text and text into speech, with the service that is set there for the profile: `/api/audio/transcribe` and `/api/audio/speak`. This computer only records and plays. The methods `voice.*` of Hermes use the microphone of its own machine, so they are not for this.

A chat and a group do both with the same code, in `src/voice/dictate.rs` and `src/voice/aloud.rs`. What is different is in `Speaks`: `src/chat/voice.rs` and `src/room/voice.rs`. “Chat” means both here, except where a group is named.

## The microphone

- It goes on only by a click or the key for it, for one chat (`Dictates::start_listening`), and never by itself, also not after an error.
- It is on only as long as the user can see that. `dictation_line` says so each time it is drawn (`Recorder::seen`), and without that the microphone goes off after a few seconds. So it also goes off if the chat is covered or in another tab. Never call `seen` from anywhere else, and never hide the line, also not in a tight tile.
- It also goes off after `LONGEST`, if the computer slept, and with the tab, the window and the app. The thread that reads the sound looks after the time, so that a busy window can't keep it on.
- There is one microphone and one voice in the whole app, also between a chat and a group: `ReadsAloud::quiet`. The one ends the other, so that the app never listens to itself.
- The button is directly left of the one that sends or stops, also in a tight tile, and stays there while it records.

## What was said

- It stays in memory, and is never written to the disk, into a log or an error. It goes only once Hermes has written it down, or the user throws it away. Whatever else ends a recording keeps it, with a way to go on. It goes with the chat into `Unsent`, and the app asks before it closes the window, also for a chat that is closed.
- Each click or key sends it to Hermes once, since that can cost money. After a lost answer, or if Hermes doesn't say that the service itself refused, the app says that another try can cost again, and never tries by itself. A recording with nothing in it isn't sent.
- The words go where the box was when the recording began, at the cursor: a message or a reply, an answer to a question, a changed message, or the question on the side. `Meant` in `src/voice/dictate.rs` keeps which one, and never guesses. If that is over, they go into the box with a line that says so, or wait until the box is free. The key follows the field of the card “On the side”, and the button is always for the message box.
- They are never sent by themselves. Enter ends a recording, and sends nothing until the words are there, also if the recording ended by itself (`Dictation::blocks_sending`). Only after Hermes couldn't write it down can the rest go out without it.
- Words belong to the question they were said for, or to a message, also if the chat was closed meanwhile (`place` in `src/chat/answer.rs`). They never become the answer to another question, and those for one that is over go into the box with a line that says so.
- The button that throws away stays in its place when “Done” goes, so that a second click on “Done” can't hit it.

## Reading aloud

- The button below an answer is there only if the user turned it on in the settings (`offers_reading_aloud`), which is off at first. Without it, there is no empty row for it either: `aloud_row` alone decides. An answer that is being read when the button is turned off goes on, and its line keeps its Stop.
- Only by a click, one answer at a time. Hermes gets it in pieces, and is asked for the next one only once the one before it is played, so that little is paid for in vain.
- `words::spoken` leaves out code, the rows of tables, addresses and paths. Hermes leaves out more itself, so don't do that here again.
- The sound is in a file that has no name any more before anything is written to it. So nothing is left of it.

## In a group

- One machine gets all of it: the one that has the group, with the profile that stores it, whoever wrote the answer. So an agent has no voice of its own, and nothing goes to a machine that the line doesn't name. The line and the tooltips name it if there are several.
- Words that were said ask nobody, since each agent costs money: `without_mentions` in `src/room/voice.rs` writes an `@` as “at”, except in a mail address. Inside a name after an `@`, they go behind it. A mention is only what the user chose or typed.
- While the list of the agents is open, the words wait, and go behind the agent that the user chooses.
- The question before a group is deleted says if something isn't written down yet. After it, the microphone can't go on there.

## What is offered

- The buttons are there only if this computer has the program, and Hermes says that the profile can do it (`Voice`). An older Hermes has none.
- `/api/audio/voice-config` has the keys of the services in its answer. Take only what `hears` and `speaks` read, and never keep, show or log the rest. The app never asks a service itself.
- The line and the tooltips say who gets the sound or the text. If that isn't known, they say only that Hermes does.
- Tests never use the real `pw-record` and `pw-play`.
