# Questions on the side

Read this before you change how the user asks something about a chat while Hermes goes on with its work.

- The card “On the side” has a field of its own, and Enter asks on the side only there. The message box always sends a message or an answer to Hermes, and its draft, its history and the queue have nothing to do with the card. The field that takes Enter has a frame in `accent`.
- The way in is a button at the end of the line that says what Hermes does, `/btw`, and Ctrl+B (Cmd+B on macOS), which also works while Hermes rests. In a narrow tile the button has only its sign.
- In a low tile, where the cards scroll, opening the card brings its field into view, and closing it brings back the question of Hermes: `View` in `src/chat/side.rs`.
- A begun reply is for the next message only, and the card says so. Words that are dictated in its field go there: [voice.md](voice.md).
- It is offered only where it can work. Once for each connection, a chat that is shown asks `prompt.btw` with an empty text. All versions that know the method refuse that before anything else, so it is free: `is_offered` in `src/side.rs`. Never ask this with anything that a later Hermes could take for a question. That a chat can only be read is known only from the first question, which is refused and costs nothing.
- Each question costs money, and Hermes keeps neither it nor its answer. So it goes out once for each Enter or click, and never again by itself. “Use again” only puts the words into the field.
- Closing the card, its tab or the chat's view loses nothing. The card comes back with the next answer, and as long as something is in it, its button is there too. A question goes away only with its own cross. Nothing of it is written to the disk.
- The answer is the event `btw.complete`, and other apps get theirs on the same chat. So only the id of the task says which question it is for. An answer that comes before that id waits for it. Only if the id was lost, the words of the question have to do, which Hermes repeats. The ids of removed questions are remembered, since their answers can be replayed and would fit the same words asked again.
- After a reconnect, the answer is looked for in the events that were missed. If some of them are gone, such as after a restart of Hermes, the app says that the answer may be lost, and still takes it if it comes.
- A chat with a question that waits stays in memory after its tab is closed (`ChatView::is_asked_aside`), also if it couldn't be read. As long as an answer can still come (`ChatView::can_hear_aside`), it is followed again after a reconnect, unlike other closed chats. The app asks before it is closed, or the chat is archived or deleted. “Delete read results…” leaves out a result with questions on the side.
- An answer that nobody sees at once gets a notification, also while the window is in use, since nothing in the list or on the tab says it.
- A text that begins with `error:` is an error, and is shown as one. An empty one is an error too.
- Files can't go with a question. Some versions of Hermes refuse them, and the empty question doesn't say which.
