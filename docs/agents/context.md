# The context of a chat

Read this before you change how the app shows how full the context of a chat is, or how it compresses a chat.

## The number

- The line below the message box has the limits of the plan at its start and the context at its end: `src/chat/limits.rs`. The limits stay text, and only the context has a ring (`ring` in `src/theme.rs`), so that the line stays calm. The word “Context” is at the edge, and doesn't move when the number comes or goes.
- In a narrow tile the word goes first, then the limits get shorter by their own rules. If not even the shortest of them fits whole, they are left out. The ring with its number goes last. In a low tile, all of the line goes: `Drawn::has_limits`.
- From 75 % and 90 % it has the colors of the limits: `limits::color`.
- What isn't known isn't shown, and never as 0. Hermes knows it while the chat has an agent that has called a model: in `usage` of `session.resume`, `message.complete` and `session.usage`. Without one, there are only sums of all that the chat used, which say nothing about the context. Then the line has the word alone, which leads to the popup. A new chat has nothing.
- A number is only for the model that it was read for, since another one can hold more or less: `Gauge` in `src/context.rs`. An event `session.usage` with nothing but `prompt_cache_warm_until: 0` says that the chat got another start, so the number is gone. An event that leaves the number out although it has `compressions` takes it away too, and any other says nothing about it.
- `session.context_breakdown` is asked when the popup opens, and once more if it is still open after the chat was compressed, and never else. It builds no agent and costs nothing. What fills the context is an estimate, and the popup says so. The names come from Hermes, but never the colors.

## Compress

- Only the button “Compress now” does it, since it costs money and details get lost. `Now::why_not` in `src/context.rs` decides when it is off, and the popup says why.
- Hermes has no `session.compress` on this connection. It is `session.mutate` with `operation: "compress"`, and Hermes works on these one after the other for each connection. Nothing else would be answered on it for minutes, in any chat of the machine. So it has a connection of its own (`Line` in `src/chat/context.rs`).
- First, a `preview` finds out the present revision of the chat. That is free. Then exactly one real request goes out, with 11 minutes to answer, as in the official app. If it is refused because the chat changed, the app says so and doesn't ask again, since the money may be spent.
- Meanwhile `ChatView::is_ready` says no, so that Enter leaves the words in the message box. Hermes would take a message, and answer it after that. The chat counts as working.
- After a lost answer, the app never asks for it again. A `preview` with the old revision waits for one that still goes on. If it is taken, the chat is as it was. If not, the event `session.updated` or a newer summary among the stored rows says that it worked. Otherwise the app says that nobody knows.
- Afterwards the chat is read again, and a notice says what came of it (`Transcript::add_note`). Hermes says the numbers in it only as text (`token_line`). They are for the messages alone, without the tools and the rest, so they never go into the ring.
- The app calls the chat by the same id as before. Hermes follows from it to the new session, if it makes one.
