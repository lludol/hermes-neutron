# Failed turns and sending again

Read this before you change the card of a failed turn, how a message is sent, changed or sent again, or what becomes of one that Hermes may not have.

- Why a turn failed comes from the fields of Hermes (`src/failure.rs`), and never from words in the text of the error. What Hermes doesn't say stays as it is, in `Item::Error`.
- The card belongs to the last turn only. Once something came after it, it is one line. The whole error is always behind “Details” or in the tooltip.
- “Retry” makes Hermes forget the message and sends it again with its files: one click sends once, and nothing does it by itself, also not after the reset or a lost connection.
- Hermes can't do both in one step, for a changed message neither. What the user wrote is always in one place: in the chat, in the message box, or in `src/chat/resend.rs`. That is on the disk before Hermes is asked to forget anything, and until the rows of the chat say that Hermes has the message. If it has neither the old nor the new one, a card shows it until the user decides, and the list says “Not sent”.
- Such a message always has a row. If its chat isn't in the list, since it has no other message, was deleted elsewhere, is in the archive or belongs to a hidden profile, the row is above the pinned chats (`src/sidebar/unsent.rs`).
- A message is on its way from the click until Hermes confirms it (`ChatView::is_sending`), and is only in memory. So the app asks before it closes the window, archives or deletes the chat, or removes its machine: `Workspace::what_ends`. To close the tab needs no question, also for a new chat, since the chat stays in memory and goes on. If it fails then, its tab comes back behind the one that is shown, with the words in the message box and a notice: `Workspace::reopen`.
- A copy in `src/chat/resend.rs` that can't be saved, and a change of a waiting message that is only begun, end with the app like a message of a group: the app tries once more to save them, and then asks, in the same question ([groups.md](groups.md)). New files that couldn't be written stay in memory and go with the next save: `UNWRITTEN` in `src/store.rs`.
- What was given back since no receipt came leaves the message box once Hermes shows a message with the same `submission_id`, but only if the user didn't change it: `Returned` in `src/chat.rs`.
- Only a clear refusal means that Hermes did nothing: `Refusal::is_sure`.
- Nothing is forgotten that came after the failed turn, nor an answer. Hermes doesn't list the messages that it writes to itself, so a reply can be to one of those: `has_only_failed` in `src/transcript/stored.rs`. Where it isn't sure, there is no “Retry”.
- A message that Hermes joined with news is never changed or sent again, since Hermes would lose the news. If its turn failed, the card has “Continue”, which keeps both.
- The first message of a run of a routine is what the routine says. It is never changed or sent again, since that would take it out of the run and wouldn't run the routine: `src/chat/run.rs`. The card says so, and where the app doesn't know yet whether it is a run, the buttons wait.
- Hermes says `truncated` for many reasons, so the card only says that the reply isn't complete. If something was written or done, it has “Continue”, which sends a normal message, and otherwise “Retry”.
- Once a tool ran, Hermes marks each failure as one not to send again, and leaves out when a limit ends. That is about doing things twice, so the card stays, with “Retry” only for what can pass (`PASSING`), and says that tools were used.
- While Hermes tries again by itself, the line of what it does says so, and there is no button.
- A page to pay on is opened only if Hermes gives one, and only with `https`.
- If a provider refused the sign-in (`layer: auth`), the same message would only fail again, so there is no “Retry”: `Item::Refused`. If the sign-in of the provider is known to be stale, the card that the chat stopped at has “How to renew”, whatever the failure was, and a card of another failure says why: [sign-ins.md](sign-ins.md).
