# Working on hermes-neutron

A small and fast desktop client for Hermes, in Rust with GPUI. It exists because the official app is slow and does far more than its user needs. So a new feature has to earn its place: when in doubt, leave it out, or put it behind a right-click or in the settings.

## Checks

Run these before you call something done:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`tests/style.rs` and the tests in `src/theme.rs` enforce the rules below that can be measured. If one fails, change your code and not the test. A new color, corner or text size needs a reason that holds for the whole app, and then goes into `src/theme.rs` and into this file.

After a change that can be seen, look at it in the running app: light and dark mode, a narrow list, a narrow tile, a long title, and the loading, empty and error states. Compare it with what is next to it.

When a feature is done, move it from "Planned" to "Works" in the table of the README, and delete it from the roadmap there, in the same pull request.

If the app looks different after your change, run `screenshots/take.sh`, which makes the two pictures of the README again with a fake Hermes. Keep it at these two, and look at them before you commit.

Don't try things out on somebody's real Hermes. Messages cost money, and a deleted chat is gone.

## How the app looks

Before you draw something new, find the thing in the app that is most like it, and use the same code. Two things that do the same look the same.

### Colors

- Take every color from `Theme::of(cx)` in `src/theme.rs`. No hex values anywhere else.
- The user chooses the set of colors (`Palette`) and whether the app is light or dark (`Mode`), and both change while it runs. So never ask the window or the system for the appearance, and keep no color outside of drawing, or renew it with `observe_global::<Theme>`. An open menu isn't built again, so its items ask for their colors when they are drawn.
- To add a set, add it to `Palette` with its values for light and dark. The tests and the settings use all that are in `Palette::ALL`. A set has values only: what a color is for, and how widgets, tags and code get theirs, is the same in all of them.
- Look at each change of colors in all sets, light and dark.
- `text` is for what the user reads, `muted` for what goes with it, `accent` for what is active or running, `success`, `warning` and `error` only for these meanings.
- `highlight` is for areas and stars, never for text, since it can't be read in light mode. Text on it has the color `on_highlight()`.
- Text needs a contrast of at least 4.5 to what is behind it, also in tags, code, buttons that are pressed and what a search found. On the chat and the list, `text` needs 10 and `muted` 6. On a row that is chosen or under the pointer, `text` needs 8, and on code 9.
- Areas have to be told apart: `panel` needs 1.06 to `background`, `raised` 1.2 to `background`, `hover` 1.2 to `panel`, and `border` 1.4 to `background`.
- `background` is behind the chat, `panel` behind the list, bars and boxes, `raised` behind the user's messages and code, `hover` under the pointer.
- GPUI Kit's widgets get their colors in `Theme::install`. If one of them has a strange color, fix it there.

### Corners

- `rounded_sm`: what is inside of something else, such as badges and code in a box.
- `rounded_md`: everything else, such as boxes, rows, messages and pictures.
- Menus and dialogs float, and keep the corners of GPUI Kit.

### Text

- `text_sm` is the normal size and is already set. `text_xs` is for details: times, badges, tools, hints. `text_xl` is for the title of a page or dialog, and for the sums of the usage. The one number that a page is about is larger: `main_number` in `src/theme.rs`.
- The user chooses the fonts and the size. So code has the font `cx.theme().mono_font_family`, and all sizes are in `rems` or in steps like `gap_2`, never in pixels, or they don't grow with the text.
- Markdown has the style `theme.markdown(..)`.
- Titles are `SEMIBOLD`. The name of a profile before a title is too. `main_number` is too. The name in a tool row is `MEDIUM`. Nothing else is bold.
- Text that may not fit is cut off with `truncate` and shown whole in a tooltip. The name of a file in its row is cut in the middle, so that its ending stays: `file_name` in `src/theme.rs`.
- Times and days are written by `src/ago.rs` only, so that they have the same words everywhere: “Tomorrow at 09:00”, “in 5m”.
- Plain text that can be selected is `selectable()`, so that it is marked and copied in its place between the replies. A selection stays in the tab where it began: `Tab::view` in `src/tiles.rs`.
- A notice between the messages is one line. What Hermes sends for it goes through `notice` in `src/transcript.rs`. What a person wrote is never a notice, and can always be read whole.
- Hermes joins news from the background and messages of the user into one row. `src/joined.rs` is the only place that takes it apart, and only if it has exactly the form of Hermes. Then each message is a bubble with only the words of the user, and the news is `Item::News`, a notice with the whole text in its tooltip. After a picture, Hermes can add notes about routines without any label. They are news too, if nothing else is there. If in doubt, all of it is shown as it is, and counts as joined.
- Hermes says after the start of a turn what it answers, and events can overtake that. So a message of the user stays in the queue or in the chat until then, and is always there exactly once: `join_others` in `src/transcript.rs`. Messages without news that one turn answers are one bubble from its start, since Hermes stores them as one and doesn't say where the next one begins.
- Since 1.1.1, the start of a turn has the message that it answers. If its `user_submission_id` isn't one of this app, it is shown at once, as `Item::Said`, so that it can't be changed or sent again before its row is read: `live_message` in `src/transcript.rs`. Only this name says whose message it is, and never the words.
- A message of the queue that was pushed stays there until the turn reads it, since Hermes gives it back if the turn ends before that. Hermes doesn't say when it reads it. So `take_due` in `src/transcript.rs` takes the first words after the tools for it, and what Hermes says of the queue decides. One that names files can't be pushed, since Hermes would get only their names.
- Only the top message of the queue has the arrow that pushes it, so that none is read before an earlier one: the first that wasn't pushed yet (`Transcript::top`). Only the last one has the pencil, since a changed message goes to the end (`Transcript::last`), and one that is still on its way to Hermes counts as behind. If that one can't be pushed or changed, the button is disabled and its tooltip says why, by the rules of `queued_controls` in Hermes. The next message can come under the pointer, so the arrow and each button that cancels one have the `guard` of the cards, with a look for each message, and take no second click of a double click. A change that was begun stays open if others come behind its message, also after a start, and the pencil stays there.
- A message of the queue that the user changes is cancelled by Hermes, and a new one comes at the end of the queue. The queue, the end of the old one, the start of the new one and the answer can come in any order, and `src/transcript/edited.rs` shows exactly one of the two. What the user wrote is in the message box or in the copy of `src/chat/resend.rs`, which is on the disk before Hermes is asked. If it isn't sure what became of it, the app asks again with the same ids: `src/chat/waiting.rs`. Until Hermes says that it doesn't have the new one, or its queue and the rows of the chat show it, that can't be dismissed, however long it takes, since Enter would send the words once more. If the old one has started, Enter does nothing, and only “Send as new” sends the text.

### Space

- Steps are 4, 8, 12, 16, 20 and 24 pixels. Between things in a row: `gap_2`. Between parts of a box: `gap_3`. In a box: `p_3`.
- Things below each other start and end at the same place. In the list, rows and the search box have 8 pixels around them, and their content starts at 16.
- An icon before a line of text goes into `icon_slot()`, so that the texts line up. Any other sign beside a text goes into `beside_text()`. Both put it at the height of the letters, which stand lower than the middle of their line.
- A line at the edge of a bar is a child at that edge, and not a border, which would take space and move the text.
- A row that changes while the user looks at it, such as one of a download, keeps its height.
- The bars at the top are all `BAR_HEIGHT` high, and form one line.
- The chat keeps to `column()`.

### The list

- Above the line are the pinned chats and the projects, and below it all other chats, the most recent first. A chat of a project is in both places, so that nothing that happens hides in a closed project.
- What opens and closes is a line like `pins_line`. It takes one line when it is closed, and buttons in it only show under the pointer.
- What a profile has is hidden with it everywhere: ask `is_shown` before you list something new. Only a message that wasn't sent is always listed.
- A chat has one menu, `add_chat_menu`, for its row, its tab and the button beside the tabs. Only a right-click also has `add_read_item`, which marks it as read or unread. A group has `add_group_menu` in the same places, with the same words.
- A button with a menu has what the menu is for in its id, never only its place. GPUI Kit keeps an open menu by the id, and it would stay for another chat or project.
- Moving a chat to a project doesn't change the folder that Hermes works in.
- What Hermes is told about reading is decided in `src/sidebar/reads.rs` only: once for each change, and never for a chat that the user didn't look at. It fails without a message, unless the user marked the chat.
- A chat only counts as read, here and for Hermes, while its newest messages are on the screen in a window in use, with nothing in front of them, and only up to what was there: `Workspace::look`. If the app isn't sure, the chat stays unread, since a dot too many costs a look, and one too few loses an answer. Before Hermes is told, `Client::mark_read` asks whether the chat has news.
- A chat that is marked as unread stays so until the user opens it again or writes in it, also if it is in view.
- The clock of a machine can differ from the one of this computer. So compare the times of its chats only with each other, never with `now()`.

### The rail and the inbox

- The rail chooses what is in the place of the list, and the open chats stay. Only the usage takes the place of both. A list of the rail is a `Section` in `src/workspace/rail.rs`. There is no icon for what no connected Hermes has, except for the groups while a message in them waits for the user.
- A count on an icon is the number of round dots in its list, and never something else. The routines have none, since what they bring is counted in the inbox.
- A notification is only for a result that came while the app runs and that the user doesn't see: `src/inbox/announce.rs` decides what is new, and those that come together are one. Nothing that was there at the start, or when a machine or profile was added, is told, and nothing that is read. It has plain text without markup or addresses, and can leave out what Hermes wrote. Nothing of it gets into a log.
- Hermes is asked for the inbox only when it says that a session changed that isn't one of the chats, and then only for that profile. A question that failed is asked again a few times. Never ask from time to time.
- Results are deleted in `src/inbox/clean.rs` only, for one and for many in the same way: look at the lists of Hermes, ask the user, look once more, and only then delete. What goes out are ids that the question counted, less those that changed since, and never one more. The call names the profile, is sent once, and nothing leaves the list before Hermes says that it is gone. After a lost answer the app looks at the list again, and never deletes again by itself.
- “Delete read results…” leaves out what is unread, runs, has a draft or was replied to. `inbox.list` doesn't say whether the user replied. The scheduler ends a run with `cron_complete`, `cron_incomplete_no_output` or `cron_suppressed`, and only a reply takes that away: `Reply` in `src/inbox/clean.rs`. If the app can't tell, the result stays, and the question says so. Where one result is deleted, the question says that the replies are lost too.
- Hermes lists only the newest 200 results of a profile, so older ones can come up after a deletion. They aren't new and are never told, and the app doesn't go on by itself.

### Routines

- What the API of Hermes calls `cron` is a routine everywhere in the app. The calls and what their answers mean are in `src/routines/calls.rs`.
- A run costs money. “Run now” is sent once for each click and never again by itself, also if no answer comes. Then the app says that it may have started. The same holds for making a routine.
- No other click starts a run without saying so. Hermes may run a routine at once when it is resumed or gets another schedule: if it was due while it was paused, or if its last run failed long ago for its period. `Due::next` in `src/routines/due.rs` is the only place that knows these rules. The preview, the times and the questions all come from it, and the app looks once more right before it sends the change.
- “Stop” is there only for a run that Hermes names in `live_execution`, and sends it once, for that run only: `src/routines/stop.rs`. Hermes ends it a moment later, so the button says so until the list doesn't have the run any more, for two minutes at most. Then it is “Stop” again, and a line says that the routine didn't stop yet. It asks first if the routine is finished after this run, since it can't run again then. Once it is gone, “Run now” in its place takes no click for a moment, since one meant for “Stop” would start a run: `RunPlace` in `src/routine.rs`.
- “Run now” also resumes a paused routine, so its button says so. If the routine was paused elsewhere meanwhile, nothing is sent.
- An attempt that Hermes refused because a run goes on isn't a run, and says nothing about the routine.
- For Hermes, the profile in a call is only a hint: it takes a routine with the same id from any other. So each change goes through `calls::change`, which looks first whether the profile still has it.
- Hermes is asked for the routines only of profiles that are in view or open, when it says that something changed. It says so only for the profile it was started with, and for runs that have a chat. So the app also asks a while after a run was due, and more often only while one runs.
- If a chat brings news of routines, they are asked for again too, since Hermes doesn't say so for other profiles: `Event::is_about_routines`.
- Hermes asks in the chat before it saves routines (`src/chat/schedule.rs`). The answer has the numbers of the chosen ones, and a card that the app can't show whole can only be refused. In a group, several at once can only be refused, since Hermes takes no numbers there.
- Only what the user changed goes out when a routine is saved, and the form names what it doesn't show. So a routine keeps its scripts, models, skills and conditions.
- A new routine that follows the clock gets the time zone of the user, and one that is there keeps its own. If Hermes can't be told the zone, the form says whose clock it is before it is saved, and shows no next run. If that isn't the zone of the user, the app says so. Times of runs are always for the clock of the user.
- A schedule that `src/routines/schedule.rs` can't read is shown as Hermes wrote it, without a guess. The same goes for expressions that Hermes reads in its own way, such as a range from a value to itself.
- What was written in a form stays when its tab is closed, until it is saved or cancelled or the app ends.

### Usage

- The page is a page of its own, in the place of the list and the tiles, since it needs space: only the rail is beside it. The list comes back as it was, also how far it was scrolled, so a list that can scroll keeps its scroll handle in its view. While the page or the settings are there, no chat is in view: `Workspace::is_covered`. Under the page, no list is in view either: `Workspace::listed`. It has its own width, `WIDTH` in `src/usage/page.rs`, and is centered in it, with the bar, the choices and the cards on the same edges. What stands beside what goes by the space that the page has (`page_width`): in a wide window up to three cards, in a narrow one a single one. Nothing is stretched: a bar of the chart has a most that it can be wide, and in a wide table, the bar for the share takes the space behind the numbers, so that they stay near the name (`Shape` in `src/usage/table.rs`).
- The periods and the provider are the first row, always in the same place. Then come the figures, the days, and the models beside the profiles. All cards are the `card` of the settings.
- The longest period is 90 days, since Hermes deletes older chats. For the same reason, nothing ever says that nothing was used: Hermes has no numbers, or no chat is known.
- Hermes reads all its chats for these numbers. So it is asked only while the page is open: when it opens, if the numbers are older than 5 minutes, and after a click. What wasn't asked yet when the page closes isn't asked. Only whether it counts its usage is asked after connecting, with a question that reads no chats (`calls::probe`), and after no answer again and again, each time after a longer pause.
- A number is true or it isn't there. What Hermes didn't send is missing and never 0, and the page names whose numbers are missing. A sum is “so far” as long as anything is loading, also a machine or profile that came later or the list of its profiles (`Machine::is_loading`), and “not complete” if one didn't answer. Until then, nothing says that there was no use. A profile without a session store has used nothing, so its 0 is true.
- Tokens with a price of 0 have an unknown price, since Hermes says 0 for that too. They count as tokens, the price leaves them out, and the page says so. Hermes also adds a price that it doesn't know as 0 to others, and the app can't see that. So the line below the price, or “About these numbers”, always says that it can be too low. Never call a model free.
- The price is what the tokens would have cost, and no bill. The page says that, and there is no price of a message, no budget and no forecast.
- All numbers are for the same time (`Span` in `src/usage/sums.rs`), and an answer for another one is dropped. Hermes counts back in whole days from now, so the month can have chats of the evening before it. They can't be taken out of the models, so “About these numbers” says how many there are. Deleted chats are in no number, and the last line of the page says that too.
- Hermes names no provider for some calls of its helpers. They count for the provider that has the same model, if exactly one has it in all that is loaded: `Owners` in `src/usage/sums.rs`, which is the only place for this, so that the providers and the rest always add up to all. What is left is one last row, “Other calls”, and its tooltip names the models. It is no choice of the provider.
- The days and the models don't add up, since only the models have the helper work. So the chart never shows a sum, and “About these numbers” says what the days leave out.
- The chart shows the price or the tokens of each day, and only the tokens if Hermes knows no price at all. A bar is divided by profile, in the colors of the profiles (`Usage::color`). Those are the colors of the list, but where two are close, one is moved away (`hues_apart` in `src/theme.rs`), by the names of all profiles of the page, five at most and the rest as “Others”. An empty day has no bar. If the first numbers come long after the start of the period, the chart begins with them and says since when Hermes has numbers (`since` in `src/usage/sums.rs`). One canvas draws all bars, and each day has one element for the pointer: `src/usage/chart.rs`.
- Numbers are short on the page and exact in the tooltip: `src/usage/words.rs`. Below a number is one short line at most. The tables come together once all have answered, and until then, placeholders of the same height are there, so that nothing moves. A profile that used nothing isn't listed.
- What has to be known about the numbers is behind one button, “About these numbers”, and only one or two short sentences are on the page. Only what is missing is always visible, as a warning at the end of the page, since it comes and goes.
- The first 8 models are listed, and the others after a click.
- The limits of the plans are a card of their own beside the profiles, or at the end where it is narrow, and don't go by the period: `src/usage/plans.rs`. It says that they count all use of a plan, also outside of Hermes. If there are none, nothing of it is there.
- A plan is there once. Profiles with the same provider, limits, numbers and times have the same account (`Usage::is_same_plan` in `src/limits.rs`). The block names them, unless they are all, and nothing is added up. Several accounts of a provider are listed on their own.
- Limits that come after the page was drawn would move other cards. So they wait for a click on “Show limits” in the bar, or until the page is opened again. Only new numbers for the same limits take the place of the old ones at once: `Plans::take`.
- The provider is chosen from a menu beside the period, since there can be many. The choice stays until the page closes, also where the provider has no numbers. Then all numbers and the limits are only of it. What Hermes doesn't split by provider, such as the days and the number of chats, isn't there: the card of the days is one line that says so. Never add up the chats of the models, since a chat can count twice.
- What was spent at OpenRouter is real money, and stays apart from the price, which is an estimate and can differ a lot: `src/usage/spent.rs`. With OpenRouter chosen, it comes first, and the estimate has its own heading and is smaller. It comes from the command `usage` of Hermes, whose texts are read strictly. What can't be read is left out. An amount that is missing is 0 only if the total is there and all else was understood.
- It is for a whole key, and for the calendar month of OpenRouter. Hermes doesn't name the key, so equal numbers are one key, and nothing is ever added up.
- The command starts a program on the machine. So it runs only while the page is open, for profiles that have OpenRouter, one at a time for each machine, and for a profile again only after 5 minutes when the page is opened, or after “Refresh”. Its `argv` is fixed but for the name of the profile, which `question` checks. Neither its output nor its errors get into a log or on the page.
- It comes late, so it waits for a click as the limits do (`Late` in `src/usage/plans.rs`). With OpenRouter chosen, one key has its place from the start.

### Groups

- A group is named by its id alone, since two connections can lead to the same one, and it is shown once. All calls for it name the profile that stores it, which can be another one than those of its agents.
- An agent is named by its `member_id`, never by its profile: two can both be `default`, on two machines. Its color comes from `rooms::members`, which keeps the colors of a group far apart.
- Who says something is told by a name and by the letters of `avatar`, and never by a color alone. Messages of the same agent in a row have one name above them. Names come from other machines, so they go through `rooms::clean`.
- An `@` at the start of a word opens the list of the agents, and so does the button: `src/room/mention.rs`. While it is open, Enter takes an agent and never sends. The list only writes text. Who is asked comes from `mentions` in `src/room/state.rs`, which reads the text as Hermes does, and the line below the box says it before anything goes out. A lead or Hermes chooses only for a new thread, and in one that goes on, all agents are asked: `RoomView::thread` in `src/room/send.rs`.
- In a message of the user, the handle of a member has the color of this agent. Nothing else has one, since a color says that this agent was asked.
- Links in what an agent writes there open only web pages, and no text names a file on a machine.
- The log shows what was said, and one line for what the user has to know. What only Hermes needs stays out of it: `kind` in `src/room/log.rs`.
- Each answer costs money. A message has one id from the start, and is sent again only by a click, with the same id. Nothing in a group is ever tried again by itself.
- What the user wrote is always in one place: in the message box, in `src/room/outbox.rs`, or in the log. The outbox belongs to no tab, and is on the disk before anything goes out. An answer of Hermes only counts for the message with its id.
- A message that wasn't sent, or may not have arrived, stays in the outbox until the user decides. Until then its group has the dot and says so in the list, also after a start and if Hermes has the group no more. It can be dismissed only if Hermes was asked for the log a minute after it went out: a question can overtake a message there, and words that are sent again as a new message cost money twice.
- Hermes is asked about a group when it says that it changed. Only one in view is asked about from time to time, as a backstop, and none that was ended.
- A group is renamed and deleted in `src/groups/change.rs` only, and only by the machine that has it. Elsewhere, the menu says why it can't be done. A lost answer to a new name is asked for again with the same `event_id`. A new name isn't news, so the group keeps its place and gets no dot.
- A group counts as deleted only if Hermes sends its tombstone, or says later that it is gone. Until then it stays in the list. `groups.disband` stops the agents and takes back all grants, or keeps the group if it can't. What the user wrote is lost with it only if the question said so.
- A question of an agent shows its avatar, its handle and its machine, since the name alone doesn't say where a command would run.
- `layout.json` has only chats, since earlier versions read it too. The arrangement with the groups is in `layout-groups.json`, and the one with all tabs in `layout-routines.json`. A new kind of tab needs a file of its own again.

### Files in a message

- In a chat, `@` lists the files and folders where the chat works: `src/chat/files_at.rs`. It is the list of the agents of a group, and both are in `src/suggest.rs`.
- It offers only what Hermes reads as a file or a folder, and writes it as `refs::path_reference` does. The other kinds that Hermes completes need their own look at what Hermes does with them.
- Enter takes what is in the list and never sends. Right after typing, it waits a moment for the answer of Hermes: `FileList` in `src/chat/files_at.rs`.
- The list never covers a card above the message box. A card closes it at once, and there is none while one is there. For the moment that a card takes no click, Enter and Tab do nothing, since they were meant for the list.
- Hermes stores what it read behind the words of the user. `refs::authored` cuts it off, so that a message is always shown, changed and sent again as it was written.

### Files that are opened and saved

- A file that the user opens is temporary, and one that he saves is his. There is one copy: “Open” takes the saved file, then the copy in the cache, and only then downloads it. “Save” moves the copy to `Hermes` in the downloads, and downloads only without one. `Copies` in `src/files/copies.rs` does all of it, for chats and groups alike, and keeps the record.
- Each row asks the record what it shows, so all tabs agree at once. The record is in memory and drawing never looks at the disk. The app looks there in the background when a chat opens or the window gets the focus, and at each click.
- What is done to a copy is done by the one who holds it (`begin`), so a download, a move and a deletion never meet. What takes long never holds the lock of the record.
- `what_goes` in `src/files/clean.rs` is the only place that decides what is deleted, and `delete` beside it the only one that does it. Nothing else deletes a copy, and nothing at all deletes in the downloads. Only files in a folder with 16 hexadecimal digits in the cache go, one by one, no link is followed, and what was written or opened in the last 10 minutes stays.
- The place of a copy is always computed, and never read from the record (`Source::id`). So a wrong record can't lead to another file. The hash in it must never change, or all copies become unknown.
- Before this rule, the folder of a group's file had the id that Hermes gave it, in no fixed form. The app can't tell such a folder from something else, so it stays.
- A copy whose size or time of change isn't that of the download was edited, and so was one with something else beside it. It only goes with “Clear now”, and only if the user ticks that.
- “Clear now” always asks. The question counts only what goes, names the edited files, and says that saved ones stay. Exactly what it counted is deleted, and what changed or came since stays: `Clearing` in `src/files/clean.rs`.
- After “Save”, a program can still have the copy open and write to its old place. So the empty folder stays there until it is old. If a file comes back, it is newer than the saved one: “Open” opens it, “Save” is there again and gives it a name of its own, and it counts as edited.
- What the user attached is his own file, and is never recorded, moved or deleted: `RemoteFile::own`.

### Limits of a plan

- The line below the message box says how much of the plan is used, for the model of the chat. It is in the space that is empty otherwise, so nothing moves when it comes or goes: `src/chat/limits.rs`. In a narrow tile the times go first, then all but the fullest limit. A limit that is all used is tried alone with its time before the times go. “1 of 3 accounts” becomes “1 of 3”, and is left out if even that doesn't fit whole. In a low one it goes before all else (`Drawn::has_limits`).
- What isn't known isn't shown, and never as 0. A limit whose reset has passed is gone. A number that is older than 15 minutes, or that Hermes couldn't read again, says how old it is, and is dropped after 6 hours.
- Hermes sends 1 % of Anthropic as 100. So a 100 of Anthropic counts only if what came before proves it, and is “Not known” otherwise: never in the line, never red. `trusted` in `src/limits.rs` is the only place for this.
- Several accounts never have an average. The line has the numbers of the one with the most left, and says “1 of 3 accounts”.
- A limit for some models, such as “Opus week”, is in the line only if the words of its name say that the model of the chat belongs to it. There is no list of families. All others are in the tooltip.
- From 75 % a number has the color `warning`, and from 90 % `error`. The number that is shown decides.
- Only `src/limits.rs` asks Hermes, once for each profile and for all chats and the page of the usage together, and never more often than every two minutes, since Hermes asks the providers no sooner: when a chat opens or gets another model, after a turn, and every five minutes while the window is in use. Hermes answers with what it has and reads in the background, so a second question follows after five seconds. While the page of the usage covers the chats, only the page asks from time to time, for all its profiles together (`Limits::want_all`). It asks a profile that never had any limits three times at most, and then only after a click on “Refresh”.

### Signs

- A round dot (`status_dot`) is a status, and a square one (`profile_dot`) is a profile.
- Only a tag is a badge, and a row has one at most. A profile is its name in its color, or a square dot where there is no space for the name. If there are several machines, their names are before it in `faint`. Each of the two has its own column.
- `loader()` means that Hermes, its subagents or the app are working: 12 in a line, 16 in an empty area. A bell means that the user has to do something. Never show a loader while the app waits for the user.
- `terminal_icon()` and “Running” mean that only commands still run in the background, and Hermes does nothing. Such a command can be a server that runs forever, so the sign never moves, and a dot for something new comes before it.
- The to-do list of Hermes is one line above the message box, closed at first: `src/chat/todo.rs`. It never has a loader, since the line above it says whether Hermes works. While Hermes does nothing, it names no item and has no `accent`, since a list can be left over from a turn that ended early. A list that is done stays until the turn is over, so that the messages move only once. In a tile that is too low, the list gives way first, then the line, and only then the queue scrolls. For that, the message box and the errors above it are measured (`src/chat/space.rs`), and the queue counts with the height that it wants (`ChatView::queue_height`). Where the line has space and the items don't, it has no arrow and takes no click. Never count the line itself, or what gives way to it, such as the height that the queue has, or the line would come and go. A card counts only if there is one: what Hermes does and the queue are none, although they are in the same `card_area`. If there are more items than fit, the bar of the cards always shows.
- Hermes always sends the whole to-do list, and the one that came last is right. Never compare its `revision`, which starts again from a lower number: `src/todo.rs`. It says `todo.updated` only for turns that were begun in one of its own apps, so the result of the tool counts too, and is all there is for messengers and workers. Once Hermes forgets a message, it may still have a list from before, but doesn't say which. So the app hides the list, to be safe, until Hermes sends one or the chat is read again.
- If the last turn of a chat failed, its row says “Limit” or “Failed” in `warning` in place of the time, and its dot has that color too. Only the chats that the app follows can say so, since the lists of Hermes don't.

### Failed turns

- Why a turn failed comes from the fields of Hermes (`src/failure.rs`), and never from words in the text of the error. What Hermes doesn't say stays as it is, in `Item::Error`.
- The card belongs to the last turn only. Once something came after it, it is one line. The whole error is always behind “Details” or in the tooltip.
- “Retry” makes Hermes forget the message and sends it again with its files: one click sends once, and nothing does it by itself, also not after the reset or a lost connection.
- Hermes can't do both in one step, for a changed message neither. What the user wrote is always in one place: in the chat, in the message box, or in `src/chat/resend.rs`. That is on the disk before Hermes is asked to forget anything, and until the rows of the chat say that Hermes has the message. If it has neither the old nor the new one, a card shows it until the user decides, and the list says “Not sent”.
- A message is on its way from the click until Hermes confirms it (`ChatView::is_sending`), and is only in memory. So the app asks before it closes the window, archives or deletes the chat, or removes its machine: `Workspace::what_ends`. To close the tab needs no question, also for a new chat, since the chat stays in memory and goes on. If it fails then, its tab comes back behind the one that is shown, with the words in the message box and a notice: `Workspace::reopen`.
- What was given back since no receipt came leaves the message box once Hermes shows a message with the same `submission_id`, but only if the user didn't change it: `Returned` in `src/chat.rs`.
- Such a message always has a row. If its chat isn't in the list, since it has no other message, was deleted elsewhere, is in the archive or belongs to a hidden profile, the row is above the pinned chats (`src/sidebar/unsent.rs`).
- Only a clear refusal means that Hermes did nothing: `Refusal::is_sure`.
- Nothing is forgotten that came after the failed turn, nor an answer. Hermes doesn't list the messages that it writes to itself, so a reply can be to one of those: `has_only_failed` in `src/transcript.rs`. Where it isn't sure, there is no “Retry”.
- A message that Hermes joined with news is never changed or sent again, since Hermes would lose the news. If its turn failed, the card has “Continue”, which keeps both.
- The first message of a run of a routine is what the routine says. It is never changed or sent again, since that would take it out of the run and wouldn't run the routine: `src/chat/run.rs`. The card says so, and where the app doesn't know yet whether it is a run, the buttons wait.
- Hermes says `truncated` for many reasons, so the card only says that the reply isn't complete. If something was written or done, it has “Continue”, which sends a normal message, and otherwise “Retry”.
- Once a tool ran, Hermes marks each failure as one not to send again, and leaves out when a limit ends. That is about doing things twice, so the card stays, with “Retry” only for what can pass (`PASSING`), and says that tools were used.
- While Hermes tries again by itself, the line of what it does says so, and there is no button.
- A page to pay on is opened only if Hermes gives one, and only with `https`.

### Buttons and questions

- One `primary` button at most in a box, for what the user most likely wants. The others are `outline`, and those in a toolbar are `ghost`.
- Buttons are `small`, and `xsmall` in a line of `text_xs`. A button that has only an icon has a tooltip.
- To refuse or cancel never stands between two ways to agree.
- One click answers one question of Hermes, and only if it was meant for it. So a click or a key press on a card counts only if nothing covered the card, its window was in use and it didn't move for a moment before: `src/chat/guard.rs`. All cards get this from `Asking`, and the one of a failed turn from `guard`, so a button needs no check of its own. What was typed as an answer asks `has_read_question`. A click too few costs another click, and one too many can't be taken back.
- While a question waits, an empty message box takes the answer, and it says so and looks like the card: `src/chat/answer.rs`. What is in it before is a draft: it goes out as a message, or is put aside by a click and comes back after the answer. An answer that the question didn't wait for, or that didn't arrive, stays in the box, and a line there says what it is now. An answer has no files, so none can be added to it.
- An answer whose confirmation was lost can be sent again while its question waits, since Hermes takes it once. Once the question is over, Hermes may have it. Then it stays out of the box, in a line with “Use again”, so that Enter alone never sends it as a message: `ChatView::kept_line`.
- The buttons of a card are `card_button` in `card_buttons`, so that they fit into the narrowest tile: they go on another line, and a long label is cut off, with a tooltip.
- All cards above the message box are an `Asking` in `src/chat/cards.rs`. What it is about scrolls inside if it is high or the tile is low, with a bar that always shows then, and its title and buttons stay in view. If a tile is too low even for that, the cards scroll together in `card_area`, with what is below them: what Hermes does, the line of the to-do list and the queue, in this order. The queue gets lower too, with the same bar, and in a narrow tile its buttons go below the text. The message box always stays in view.
- Who gets how much of a low tile is decided in `Drawn::share` in `src/chat/space.rs` only: the text and its button first, then the line about access, then the question of Hermes, and then all else. A draft gets lower, but not below three lines, and the files and the list of what runs in the background scroll. If there is no space even for the least of all, the tile is tight: the message box has only the line about access, the text and the button that sends, and its other parts and buttons scroll with the cards. What is measured for this never depends on what is decided from it, or parts would come and go.
- What an approval does comes from the fields of Hermes only (`src/effect.rs`), and stands before the command and the buttons. What Hermes doesn't send isn't shown, and what it doesn't know is said to be unknown.
- If Hermes asks in a turn that was begun elsewhere, the chat is read again once, so that the message is above the question: `ChatView::read_question`.
- What can't be undone asks first, with `ask::confirm`. For a name, there is `ask::name`. What can be undone happens at once, without a question and without a message.
- A question can have one more thing to tick (`ask::confirm_with`), if without it less is lost. It is never ticked at first.
- What takes long shows how far it is, says how long it still takes only if that is known, and can be cancelled. Below half a second, only a loader shows. Nothing is left of what was cancelled. All files that the user opens or saves go through `Copies`, or `save_new` if they aren't from Hermes.
- Errors say what didn't work and what to do, next to where it happened. What the user wrote is never lost.
- Labels are short and in plain words: a verb for a button, no exclamation marks.

### Shortcuts

- They are all in `workspace::bind_keys`. They work wherever the cursor is, but not behind a dialog.
- Up and Down in the message box are not among them. They bring back earlier messages only if the box is empty, or has one of them unchanged with the cursor at its end: `src/chat/recall.rs`. Only what the user typed, and Hermes took, goes into that history: never an answer, a secret or a text of the app. It stays in memory: `src/history.rs`.

## Files

- Only one copy of the app uses a state folder, since each writes whole files from what it has in memory. `store::is_alone` takes a lock before anything is read, which ends with the app, also after a crash. A second copy only says that the app is open: `src/second.rs`.
- What can't be read of `groups.json`, `resends.json` and `files.json` is kept in a file with `-unread` in its name, before anything is saved, and the rest is read entry by entry. As long as there is such a file for `files.json`, a copy without a record counts as edited, so that nothing more is deleted: `kind` in `src/files/clean.rs`.

## How it stays fast

- Never block the UI thread. Requests, files and images go to `cx.background_spawn`.
- A request that can take Hermes long, such as those for the usage and the limits, goes to `Session::aside` instead: two threads for each machine and kind (`src/aside.rs`). `cx.background_spawn` has only as many places as there are processors, and the chats need them. What nobody waits for any more isn't started.
- Don't use GPUI Kit's `Spinner` or `ShimmerText`, which draw their view again for every frame. Use `loader()`.
- On Linux, the fonts come from the index of fontconfig, in the changed copy of `cosmic-text`. Never read all font files: there can be thousands, and after a boot that takes seconds. So take them from `cosmic_text::FontSystem`, and not from `load_system_fonts`.
- Lists draw only the rows that can be seen (`uniform_list`, `MessageScroller`).
- The list and the messages are cached views. Call `cx.notify` on the view that changed, and only when something did change.

## Connection

- Hermes takes messages, files and answers only for a chat that this connection follows, and has one subscription for each. So nothing but `Subscription` in `src/gateway.rs` ends one, once no part of the app needs it and no question for one is on its way.
- A chat takes events only while it has a connection. A closed one gets none after a reconnect, and reads all again when it is opened.

## Security

- Passwords are only in the keyring of the system. Never write one to a file, a log or an error, and neither the address of the socket, which has a ticket in it.
- What the user types because Hermes asks for a secret stays in `src/secret.rs`, goes out with `Gateway::respond`, and is forgotten.
- What Hermes does on the user's computer goes through `src/device.rs`, which only runs what has a grant. The user allows it for a chat, or not: there is one question, and nothing in between, such as a time limit or a question for each command.
- `Access::allow` is the only place that makes a grant, one for each request and only for the chat with the access. Never give Hermes one with the scope `session`: it would use it for commands and the screen alike. A grant for the screen runs only what `src/screen.rs` knows and writes itself, never the text of Hermes. Before you add a tool of the driver there, make sure that it can't run programs, read or write files, or reach the window of this app.
- Hermes knows this computer in all chats, unless the user turns that off in the settings. That is no permission: a chat has no access until the user gives it to this one chat. Only `ChatView::begin_access` does it, after a click in the dialog of the button (`ask::confirm`) or on the card when Hermes asks. Both show the same `WARNING`. Never save the access. It ends with “End access”, the switch in the settings, the tab, the chat, the machine or its address or login, and the app, and with it all that still runs. It also ends if Hermes can't open the chat any more (`Refusal::is_final`) or is too old for it. A lost connection doesn't end it, and neither does time: what runs goes on, and the same `ChatView` goes on after the next connection without a click. But nothing that Hermes asked or got over the old connection counts after that: the cards go without an answer, the grants are dropped, and the answer of a command goes only to the connection that it came from. `ChatView::pause_access` does this. Nothing but a click gives the access again once it has ended. Without it, only the tools `terminal` and `computer_use` may ask for it.
- If a chat with the access isn't done (`ChatView::is_using_computer`), the app asks before it closes the window or the tab, and before it archives or deletes the chat or removes its machine. The text is `ask::what_ends`. To cancel keeps everything as it is. Otherwise all closes at once.
- As long as a chat has the access, `ChatView::access_line` says so above the message, and its tab has the sign. Never hide them.
- Each `device.*` request gets exactly one answer, from the chat that `device::route` finds by session and profile, or from the workspace if there is none. A chat never answers for another one.
- The description of this computer goes to Hermes only, and never into a log or an error.
- The card shows the whole command, also letters that can't be seen. Neither commands nor their output get into a log.
- The agents of a group have no access to this computer, and nothing in a group offers it. What they ask for finds no chat, and the workspace refuses it.
- What lets a machine ask an agent of another one (`grant`) is a secret. It goes from one machine to the other in `src/groups/setup.rs`, and never into a file, a log or an error. Only a click gives one, for making the group or for “Connect again”, and a message only renews the one of an agent that has joined. The plan of a group is saved before each grant. If making a group fails, all of it is taken back, and what can't be is tried again when the machines are connected.
- Only HTTPS, except for this computer.
- This repository is public: no real addresses, names, chats or logins in code, tests, pictures or commits.
