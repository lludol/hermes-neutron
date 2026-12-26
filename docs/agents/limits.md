# Limits of a plan

Read this before you change the limits of a plan, also on the page of the usage.

- The line below the message box says how much of the plan is used, for the model of the chat. It is in the space that is empty otherwise, so nothing moves when it comes or goes: `src/chat/limits.rs`. In a narrow tile the times go first, then all but the fullest limit. A limit that is all used is tried alone with its time before the times go. “1 of 3 accounts” becomes “1 of 3”, and is left out if even that doesn't fit whole. In a low one it goes before all else (`Drawn::has_limits`). At the end of the same line is the context of the chat: [context.md](context.md).
- What isn't known isn't shown, and never as 0. A limit whose reset has passed is gone. A number that is older than 15 minutes, or that Hermes couldn't read again, says how old it is, and is dropped after 6 hours.
- Hermes sends 1 % of Anthropic as 100. So a 100 of Anthropic counts only if what came before proves it, and is “Not known” otherwise: never in the line, never red. `trusted` in `src/limits.rs` is the only place for this.
- Several accounts never have an average. The line has the numbers of the one with the most left, and says “1 of 3 accounts”.
- A limit for some models, such as “Opus week”, is in the line only if the words of its name say that the model of the chat belongs to it. There is no list of families. All others are in the tooltip.
- From 75 % a number has the color `warning`, and from 90 % `error`. The number that is shown decides.
- Only `src/limits.rs` asks Hermes, once for each profile and for all chats and the page of the usage together, and never more often than every two minutes, since Hermes asks the providers no sooner: when a chat opens or gets another model, after a turn, and every five minutes while the window is in use. Hermes answers with what it has and reads in the background, so a second question follows after five seconds. While the page of the usage covers the chats, only the page asks from time to time, for all its profiles together (`Limits::want_all`). It asks a profile that never had any limits three times at most, and then only after a click on “Refresh”.
