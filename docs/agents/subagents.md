# Following and correcting a subagent

Read this before you change `src/steps.rs`, `src/chat/follow.rs`, `src/work.rs` or `src/chat/background.rs`.

## What it shows

- A subagent opens in the place of the messages. So the message box, the cards with a question of Hermes and the list of what runs stay in view, in every width. In a low tile the list is folded when one is opened. If there isn't even space for its title, such as with a question of Hermes, nothing is shown in its place: `Drawn::is_flat`.
- The steps are from the live log of Hermes (`subagent.tail`). It has only the last 16 KB, cuts long texts, and makes each of them one line, so they are shown as plain text and not as Markdown. What was read before stays as long as the subagent is open: `Log::read`.
- Hermes has no log before a subagent starts, and none soon after it ends. Say which of these it is, and never that there were no steps.
- How it ended is known only from its event. If it is only gone from the list, it is “Ended”, and not “Done”.

## When Hermes is asked

- Events say when there is something new. Results of tools have no event, so the steps are read every 5 seconds too. This is an exception to asking only after a change. It is never more than once a second.
- Only the subagent in view is asked for. When it isn't drawn any more, such as on a hidden tab, this ends after 3 seconds, and goes on when it is drawn again.

## Corrections

- The box says that it is only for the subagent, in words, and has a border in `accent`. This is never cut off.
- What the user wrote leaves the box only once Hermes took it, or the subagent has read it. It also stays when the panel, the tab or the chat is closed, and the message box says so.
- “Taken” isn't “read”: a subagent reads after its current step, and can end before. Then the words come back into the box. So it is followed until this is clear, also after the panel is closed.
- After an answer that isn't clear, the app looks among the messages of the subagent (`session.transcript` with `subagent_id`). Sending again needs a click of its own, and looks once more before it sends.
