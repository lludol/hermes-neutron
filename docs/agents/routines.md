# Routines

Read this before you change routines, their runs, their form or their schedules.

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
