//! The commands of a chat: the list that opens above the message box when the user types a `/`, what a command that is
//! sent does, and what it says. What a text means is decided in `src/commands.rs`.
//!
//! The list only writes. A command runs when the user sends it, once, and never again by itself. If it doesn't run, its
//! text is back in the message box.

use super::{ChatEvent, ChatView, Wish, context::Line, guard::LOOK};
use crate::{
    api::Session,
    commands::{self, Catalog, Choice, Now, Own, Run, Typed, Verdict},
    gateway::{Gateway, Refusal, is_unknown},
    goal::Kind,
    suggest::{self, around},
    theme::{Theme, icon_slot, loader},
    transcript::Phase,
};
use anyhow::{Result, anyhow};
use futures::{FutureExt, select_biased};
use gpui::{
    Context, Deferred, Div, ScrollStrategy, SharedString, Task, UniformListScrollHandle, Window, div,
    prelude::*, rems,
};
use serde_json::{Value, json};
use std::{
    fmt,
    sync::Arc,
    time::{Duration, Instant},
};

/// A command that is done sooner doesn't say that it runs.
const SOON: Duration = Duration::from_millis(400);

/// What `/new` says in the one chat of an agent.
const GOES_ON: &str = "An agent has one chat, so this one goes on. Hermes sums up what was said so far.";

const NO_REPLY: &str = "A command can't be a reply. Take the reply away first.";

/// An output with more lines may not fit in the view.
const MANY_LINES: usize = 20;

#[derive(Default)]
pub(super) struct Commands {
    /// Those of the last answer. Without one, each text is a message.
    catalog: Option<Arc<Catalog>>,
    asking: Option<Task<()>>,
    /// Hermes is too old to list them, or didn't.
    is_missing: bool,
    is_too_old: bool,
    open: Option<Open>,
    /// The user closed the list. It stays closed for this command, or for its name.
    closed: Option<Option<String>>,
    note: Option<Note>,
    running: Option<Running>,
    taken: Option<Taken>,
}

/// The Enter that chose a command. The same key press, or the second one of a double press, must not run it.
struct Taken {
    at: Instant,
    is_down: bool,
}

struct Open {
    typed: Typed,
    choices: Vec<Choice>,
    chosen: usize,
    scroll: UniformListScrollHandle,
}

/// Why the text in the box didn't go out.
struct Note {
    says: SharedString,
    /// The text that it is about. If the user changes that, it goes.
    text: String,
    since: Instant,
    is_error: bool,
}

struct Running {
    /// With its slash.
    name: SharedString,
    is_slow: bool,
    _task: Task<()>,
}

/// Hermes made no message of a command, so nothing went out.
#[derive(Debug)]
pub(super) struct NotStarted(String);

impl fmt::Display for NotStarted {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for NotStarted {}

/// What becomes of a text that the user sends.
pub(super) enum Fate {
    Message,
    /// Hermes makes the message.
    Prompt(String),
    /// It was a command, or it stays in the box.
    Done,
}

impl Commands {
    /// Another connection can have another Hermes.
    pub fn reset(&mut self) {
        let (note, running, taken) = (self.note.take(), self.running.take(), self.taken.take());
        *self = Self { note, running, taken, ..Self::default() };
    }

    /// Whether Enter still belongs to the choice. A held key repeats for as long as it is down.
    pub fn keeps_enter(&self, now: Instant) -> bool {
        self.taken.as_ref().is_some_and(|it| it.is_down || now.saturating_duration_since(it.at) < LOOK)
    }

    pub fn enter_released(&mut self) {
        self.taken.iter_mut().for_each(|it| it.is_down = false);
    }

    /// The box doesn't hear any more when the key is released.
    pub fn left(&mut self) {
        self.close();
        self.taken = None;
    }

    /// Closes the list, and says whether it was open.
    pub fn close(&mut self) -> bool {
        self.open.take().is_some_and(|open| !open.choices.is_empty())
    }
}

/// What a command said, or the message that Hermes made of it.
enum Answer {
    Output(String),
    Message {
        text: String,
        remark: Option<String>,
    },
    /// It goes into the message box, and the user decides.
    Draft(String),
}

impl Answer {
    fn parse(answer: &Value) -> Self {
        let text = |name: &str| answer[name].as_str().map(str::trim).filter(|it| !it.is_empty());
        let message = || text("message").unwrap_or_default().to_owned();
        match answer["type"].as_str() {
            // For the others, it only says that they begin.
            Some("skill") => Self::Message { text: message(), remark: text("notice").map(str::to_owned) },
            Some("send") => Self::Message { text: message(), remark: None },
            Some("prefill") => Self::Draft(message()),
            _ => {
                let output = answer["output"].as_str().unwrap_or_default();
                Self::Output([output, text("warning").unwrap_or_default()].join("\n\n").trim_end().to_owned())
            }
        }
    }
}

/// Why a command that Hermes refused didn't run.
fn reason(refusal: &Refusal) -> String {
    let detail = refusal.data["detail"].as_str().unwrap_or_default();
    let reason = match refusal.message.as_str() {
        "cwd_unavailable" => "The folder of this chat isn't there any more.",
        "permission_denied" => "You aren't allowed to run it.",
        "runtime_draining" => "Hermes is about to restart. Try again in a moment.",
        "unsupported_command" | "command_unavailable" if !detail.is_empty() => detail,
        "unsupported_command" | "command_unavailable" => "Hermes can't run it here.",
        other => return [other, detail].join(". ").trim_end_matches(['.', ' ']).to_owned() + ".",
    };
    reason.to_owned()
}

/// What Hermes makes of a command that starts a turn, and what it says about that.
pub(super) async fn message_of(gateway: &Gateway, message: &Value) -> Result<(String, Option<String>)> {
    let params = json!({
        "session_id": message["session_id"], "profile": message["profile"], "command": message["text"],
    });
    let answer = gateway.call("slash.exec", params).await.map_err(|error| {
        let refusal = error.downcast_ref::<Refusal>();
        anyhow!(NotStarted(refusal.map_or_else(|| error.to_string(), reason)))
    })?;
    match Answer::parse(&answer) {
        Answer::Message { text, remark } if !text.is_empty() => Ok((text, remark)),
        Answer::Output(why) if !why.is_empty() => Err(anyhow!(NotStarted(why))),
        _ => Err(anyhow!(NotStarted("Hermes made no message of it.".into()))),
    }
}

/// Runs a command over a connection of its own, since Hermes answers one request after the other. So a long one holds
/// up neither the chats nor an answer that it waits for itself.
async fn run(session: Session, params: Value) -> Result<Value, String> {
    let didnt = |why: &str| Err(format!("{} didn't run. {why}", name_of(&params)));
    let Ok(mut line) = Line::open(&session).await else { return didnt("Hermes can't be reached.") };
    match line.work("slash.exec", params.clone()).await {
        Ok(answer) => Ok(answer),
        Err(error) => match error.downcast_ref::<Refusal>().filter(|it| it.is_sure()) {
            Some(refusal) => didnt(&reason(refusal)),
            None => Err(format!("Hermes didn't say what became of {}. It may have run.", name_of(&params))),
        },
    }
}

fn name_of(params: &Value) -> &str {
    params["command"].as_str().unwrap_or_default().split_whitespace().next().unwrap_or_default()
}

impl ChatView {
    /// Whether the text in the box can be a command. An answer or the change of a message is only text.
    fn can_command(&self) -> bool {
        self.is_live()
            && !self.is_closed()
            && !self.is_preparing
            && !self.answer_box.is_open()
            && self.editing.is_none()
            && !self.commands.is_too_old
    }

    /// Opens the list if the user typed, and changes or closes it after the text or the cursor changed.
    pub(super) fn look_for_command(&mut self, is_typed: bool, cx: &mut Context<Self>) {
        let composer = self.composer.read(cx);
        let text = composer.value();
        let (cursor, is_composing) = (composer.cursor(), composer.is_composing());
        let is_cursor = composer.selected_range().is_empty() && composer.selections().len() == 1;
        if self.commands.note.take_if(|note| note.text != text.trim()).is_some() {
            cx.notify();
        }
        let is_idle = self.commands.open.is_none() && self.commands.closed.is_none();
        if is_idle && (!is_typed || !text.starts_with('/')) || is_composing {
            return;
        }
        let can_list = is_cursor && self.can_command() && !self.files_at.has_card();
        let typed = commands::typed(&text, cursor).filter(|_| can_list);
        let list = &mut self.commands;
        list.closed.take_if(|closed| typed.as_ref().is_none_or(|typed| typed.command != *closed));
        let typed = typed.filter(|_| list.closed.is_none());
        match (&mut list.open, typed) {
            (Some(open), Some(typed)) if open.typed == typed => return,
            (Some(open), Some(typed)) => open.typed = typed,
            (open @ None, Some(typed)) if is_typed => {
                let is_name = typed.command.is_none();
                *open = Some(Open {
                    typed,
                    choices: Vec::new(),
                    chosen: 0,
                    scroll: UniformListScrollHandle::new(),
                });
                // There can be new skills since the last time, and what is known is shown until then.
                if is_name || self.commands.catalog.is_none() {
                    self.ask_for_commands(cx);
                }
            }
            (None, _) => return,
            (open, _) => *open = None,
        }
        self.find_choices();
        cx.notify();
    }

    fn command_state(&self) -> Now {
        Now {
            is_new: self.key.is_new(),
            is_permanent: self.is_permanent,
            is_working: self.transcript.phase != Phase::Idle,
            has_side: self.can_ask_aside(),
            has_goals: self.can_offer_goal(),
        }
    }

    fn find_choices(&mut self) {
        let now = self.command_state();
        let Commands { open: Some(open), catalog: Some(catalog), .. } = &mut self.commands else { return };
        open.choices = catalog.choices(&open.typed, now);
        open.chosen = 0;
        open.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn ask_for_commands(&mut self, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone().filter(|_| self.commands.asking.is_none()) else { return };
        let mut params = self.params(json!({}));
        if self.key.is_new() {
            params.as_object_mut().map(|params| params.remove("session_id"));
        }
        let asking = cx.background_spawn(async move {
            let answer = gateway.call("commands.catalog", params).await;
            answer.map(|answer| Catalog::parse(&answer))
        });
        self.commands.asking = Some(cx.spawn(async move |this, cx| {
            let answer = asking.await;
            this.update(cx, |this, cx| this.commands_arrived(answer, cx)).ok();
        }));
    }

    fn commands_arrived(&mut self, answer: Result<Catalog>, cx: &mut Context<Self>) {
        let list = &mut self.commands;
        list.asking = None;
        list.is_missing = answer.is_err();
        list.is_too_old = answer.as_ref().is_err_and(is_unknown);
        match answer {
            Ok(catalog) => list.catalog = Some(Arc::new(catalog)),
            Err(_) if list.is_too_old => list.open = None,
            // What was known stays.
            Err(_) => {}
        }
        self.find_choices();
        cx.notify();
    }

    /// Does what the user sends, unless it is a message.
    pub(super) fn take_command(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> Fate {
        // It came back a moment ago, so the key was meant for something else.
        if self.commands.note.as_ref().is_some_and(|it| it.is_error && it.since.elapsed() < LOOK) {
            return Fate::Done;
        }
        if commands::split(text).is_none() || self.commands.is_too_old {
            return Fate::Message;
        }
        let Some(catalog) = self.commands.catalog.clone() else {
            // The text can be from the last time, when the list was never asked for.
            if self.commands.asking.is_none() && !self.commands.is_missing {
                self.ask_for_commands(cx);
            }
            if self.commands.asking.is_none() {
                return Fate::Message;
            }
            self.note(
                text,
                "Hermes is still listing its commands. Press Enter again in a moment.".into(),
                cx,
            );
            return Fate::Done;
        };
        match catalog.verdict(text, self.command_state()) {
            Verdict::Message => Fate::Message,
            // Hermes would put the quote before its text, and not know the command any more.
            Verdict::Prompt(_) if self.quote.is_some() => {
                self.note(text, NO_REPLY.into(), cx);
                Fate::Done
            }
            Verdict::Prompt(text) => Fate::Prompt(text),
            Verdict::Refuse(why) => {
                self.note(text, why, cx);
                Fate::Done
            }
            Verdict::App(own, words) => {
                match self.do_own(own, words, window, cx) {
                    Ok(()) => self.clear_box(window, cx),
                    Err(why) => self.note(text, why.into(), cx),
                }
                Fate::Done
            }
            Verdict::Run(run) => {
                match &self.commands.running {
                    Some(running) => {
                        let why = format!("{} still runs. Wait until it is done.", running.name);
                        self.note(text, why, cx);
                    }
                    None => {
                        self.clear_box(window, cx);
                        self.run_command(run, window, cx);
                    }
                }
                Fate::Done
            }
        }
    }

    fn clear_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commands.note = None;
        self.composer.update(cx, |composer, cx| composer.set_value("", window, cx));
    }

    /// Says why a text stays in the box.
    pub(super) fn note(&mut self, text: &str, says: String, cx: &mut Context<Self>) {
        let note =
            Note { says: says.into(), text: text.trim().to_owned(), since: Instant::now(), is_error: false };
        self.commands.note = Some(note);
        cx.notify();
    }

    /// Uses what the app has for it anyway, or says why it can't.
    fn do_own(
        &mut self,
        own: Own,
        words: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        match own {
            // An agent has only this chat, so it starts afresh in it, as in the official app.
            Own::NewChat if self.is_permanent => {
                self.try_compress(cx)?;
                let changes = self.transcript.add_output("/new".into(), GOES_ON.into());
                self.changed(changes, cx);
            }
            Own::NewChat => cx.emit(ChatEvent::Wants(Wish::NewChat)),
            Own::Usage => cx.emit(ChatEvent::Wants(Wish::Usage)),
            Own::Title if self.is_permanent => {
                return Err("This is the one chat of the agent, so it is called like it.");
            }
            Own::Title => cx.emit(ChatEvent::Wants(Wish::Rename(words))),
            Own::Model => self.open_picker(window, cx),
            Own::Stop if self.transcript.phase == Phase::Working => self.stop(cx),
            Own::Stop => return Err("Hermes isn't working now, so there is nothing to stop."),
            Own::Compress => self.try_compress(cx)?,
            Own::Context if !self.open_context(cx) => {
                return Err("Hermes doesn't say what fills the context of this chat.");
            }
            Own::Context => {}
            Own::Aside => self.ask_words_aside(words, window, cx)?,
            Own::Goal => self.fill_goal_form(Kind::Goal, &words, window, cx)?,
            Own::Loop => self.fill_goal_form(Kind::Loop, &words, window, cx)?,
        }
        Ok(())
    }

    fn run_command(&mut self, run_: Run, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        // What it says comes among the messages.
        self.close_subagent(cx);
        let params = self.params(json!({"command": run_.text}));
        let name = SharedString::from(name_of(&params).to_owned());
        let working = cx.background_spawn(run(session, params));
        let task = cx.spawn_in(window, async move |this, cx| {
            let mut working = working.fuse();
            let mut soon = cx.background_executor().timer(SOON).fuse();
            let answer = loop {
                select_biased! {
                    answer = working => break answer,
                    () = soon => {
                        this.update(cx, |this, cx| {
                            this.commands.running.iter_mut().for_each(|it| it.is_slow = true);
                            cx.notify();
                        })
                        .ok();
                    }
                }
            };
            this.update_in(cx, |this, window, cx| this.command_ran(&run_, answer, window, cx)).ok();
        });
        self.commands.running = Some(Running { name, is_slow: false, _task: task });
        cx.notify();
    }

    fn command_ran(
        &mut self,
        run: &Run,
        answer: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commands.running = None;
        cx.notify();
        match answer.map(|answer| Answer::parse(&answer)) {
            Ok(Answer::Output(text)) => {
                let text = if text.is_empty() { text } else { commands::output(&text, run.is_shell) };
                // Of a long one, the start matters. Else the chat goes on following its end.
                let is_long = text.lines().count() > MANY_LINES && self.transcript.phase == Phase::Idle;
                let changes = self.transcript.add_output(run.text.clone(), text);
                let count = changes.len();
                self.changed(changes, cx);
                let start = self.transcript.entries().len().saturating_sub(count);
                self.scroller.update(cx, |scroller, cx| match is_long && count > 0 {
                    true => _ = scroller.scroll_to_item(start, cx),
                    false => scroller.scroll_to_end(cx),
                });
            }
            // The user's own command stands for one that starts a turn.
            Ok(Answer::Message { text, .. }) if self.is_ready() => {
                self.send_made(run.text.clone(), text, window, cx);
            }
            Ok(Answer::Message { .. }) => {
                self.back_in_box(run, format!("{} didn't start.", run.text), window, cx);
            }
            Ok(Answer::Draft(text)) => self.give_back(text, Vec::new(), None, window, cx),
            Err(why) => self.back_in_box(run, why, window, cx),
        }
    }

    /// The text of a command that didn't run, or may have, is back in the box. If the user has written something there
    /// meanwhile, it comes after that, so that the command doesn't take those words for its own.
    fn back_in_box(&mut self, run: &Run, why: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.put_aside(&run.text, &[], &None) {
            self.composer.update(cx, |composer, cx| {
                let both = [composer.value().trim_end(), &run.text].join("\n\n").trim_start().to_owned();
                let end = both.len();
                composer.set_value(both, window, cx);
                composer.set_selected_range(end..end, cx);
            });
        }
        let text = self.composer.read(cx).value();
        self.note(&text, why, cx);
        self.commands.note.iter_mut().for_each(|note| note.is_error = true);
    }

    /// What runs now, if that takes a while, or what waits until the reply is written.
    pub(super) fn command_line(&self, theme: Theme) -> Option<Div> {
        let says = match &self.commands.running {
            Some(running) if running.is_slow => format!("Running {}", running.name),
            None if self.transcript.has_hidden_results() => "The output comes after this reply".into(),
            _ => return None,
        };
        let sign = self.commands.running.is_some().then(|| loader(12., theme.accent));
        let line = div().flex().flex_none().items_center().gap_2().px_2().h(rems(1.75));
        let line = line.text_xs().text_color(theme.muted).child(icon_slot().children(sign));
        Some(line.child(div().min_w_0().truncate().child(says)))
    }

    /// Why the text in the box didn't go out.
    pub(super) fn command_note(&self, theme: Theme) -> Option<Div> {
        let note = self.commands.note.as_ref()?;
        let color = if note.is_error { theme.error } else { theme.warning };
        Some(div().px_2().text_xs().text_color(color).child(note.says.clone()))
    }

    /// The choices, if the list is open.
    fn choices_shown(&self) -> &[Choice] {
        let open = self.commands.open.as_ref().filter(|_| self.can_command() && !self.files_at.has_card());
        open.map(|open| open.choices.as_slice()).unwrap_or_default()
    }

    /// Writes the chosen command. If it is written already, Enter goes on and runs it. Returns whether the key was for
    /// the list.
    pub(super) fn take_choice(
        &mut self,
        is_enter: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.choices_shown().is_empty() || self.composer.read(cx).is_composing() {
            return false;
        }
        let Some(open) = &self.commands.open else { return false };
        let text = self.composer.read(cx).value();
        // A name that is typed whole means itself, also if it can't be chosen, and not a longer one below it.
        let is_whole = |catalog: &Arc<Catalog>| open.chosen == 0 && catalog.is_name(&text, &open.typed);
        let is_written = open.choices.get(open.chosen).is_some_and(|it| it.is_written(&text, &open.typed));
        if is_enter && (is_written || self.commands.catalog.as_ref().is_some_and(is_whole)) {
            self.commands.close();
            return false;
        }
        self.write_choice(open.chosen, window, cx);
        if is_enter {
            self.commands.taken = Some(Taken { at: Instant::now(), is_down: true });
        }
        true
    }

    fn write_choice(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.commands.open else { return };
        let composer = self.composer.read(cx);
        let text = composer.value();
        // The text can have changed since the list was drawn.
        if commands::typed(&text, composer.cursor()).as_ref() != Some(&open.typed) {
            return;
        }
        let Some(choice) = open.choices.get(index) else { return };
        let (range, new, cursor) = choice.insertion(&text, &open.typed);
        self.commands.closed = Some(open.typed.command.clone());
        self.commands.close();
        self.write_taken(range, new, cursor, window, cx);
    }

    /// Moves in the list. Returns whether it is open.
    pub(super) fn step_choice(&mut self, is_down: bool, cx: &mut Context<Self>) -> bool {
        let count = self.choices_shown().len();
        if count == 0 {
            return false;
        }
        if !self.composer.read(cx).is_composing()
            && let Some(open) = &mut self.commands.open
        {
            open.chosen = around(open.chosen, is_down, count);
            open.scroll.scroll_to_item(open.chosen, ScrollStrategy::Nearest);
            cx.notify();
        }
        true
    }

    /// Closes the list for what is typed now. Returns whether it was open.
    pub(super) fn close_choices(&mut self, cx: &mut Context<Self>) -> bool {
        if self.choices_shown().is_empty() || self.composer.read(cx).is_composing() {
            return false;
        }
        self.commands.closed = self.commands.open.as_ref().map(|open| open.typed.command.clone());
        self.commands.close();
        cx.notify();
        true
    }

    pub(super) fn command_list(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Deferred> {
        let count = self.choices_shown().len();
        let open = self.commands.open.as_ref().filter(|_| count > 0)?;
        let row = move |this: &mut Self, index: usize, cx: &mut Context<Self>| {
            let open = this.commands.open.as_ref();
            let Some((open, choice)) = open.and_then(|open| Some((open, open.choices.get(index)?))) else {
                return div().into_any_element();
            };
            let choose = move |this: &mut Self| {
                let Some(open) = &mut this.commands.open else { return false };
                std::mem::replace(&mut open.chosen, index) != index
            };
            let whole = [choice.text.as_str(), &choice.about].join("\n").trim_end().to_owned();
            let id = SharedString::from(format!("command {}", choice.text));
            let about = div().min_w_0().truncate().text_xs().text_color(theme.muted);
            let about = about.child(choice.about.clone());
            // A long name leaves something for what it does.
            let name = div().flex_none().max_w(gpui::relative(0.7)).truncate().child(choice.text.clone());
            suggest::row(id, whole.into(), index == open.chosen, theme, choose, cx)
                .w_full()
                .px_2()
                .gap_2()
                .on_click(cx.listener(move |this, _, window, cx| this.write_choice(index, window, cx)))
                .child(name)
                .child(about)
                .into_any_element()
        };
        Some(suggest::long_list("commands", count, &open.scroll, self.files_at.place(), window, cx, row))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_a_command_says() {
        let output = |answer: Value| match Answer::parse(&answer) {
            Answer::Output(text) => text,
            _ => panic!("{answer}"),
        };
        assert_eq!(output(json!({"type": "exec", "output": "  a\nb\n"})), "  a\nb");
        assert_eq!(output(json!({"output": "a", "warning": "b"})), "a\n\nb");
        assert_eq!(output(json!({"type": "exec"})), "");
        let made = json!({"type": "skill", "message": "long", "display": "/work", "notice": "Skipped: b"});
        assert!(matches!(
            Answer::parse(&made),
            Answer::Message { text, remark: Some(remark) } if text == "long" && remark == "Skipped: b"
        ));
        let made = json!({"type": "send", "message": "long", "display": "/plan", "notice": "Planning"});
        assert!(matches!(Answer::parse(&made), Answer::Message { remark: None, .. }));
        assert!(matches!(Answer::parse(&json!({"type": "prefill", "message": "x"})), Answer::Draft(_)));
    }

    #[test]
    fn the_enter_that_chose_runs_nothing() {
        let (start, short) = (Instant::now(), Duration::from_millis(100));
        let mut commands = Commands::default();
        assert!(!commands.keeps_enter(start));
        commands.taken = Some(Taken { at: start, is_down: true });
        assert!(commands.keeps_enter(start + short) && commands.keeps_enter(start + LOOK * 9), "it is held");
        commands.reset();
        assert!(commands.keeps_enter(start + LOOK * 9), "also after a reconnect");
        commands.enter_released();
        assert!(commands.keeps_enter(start + short), "a double press");
        assert!(!commands.keeps_enter(start + LOOK));
        commands.taken = Some(Taken { at: start, is_down: true });
        commands.left();
        assert!(!commands.keeps_enter(start + short));
    }

    #[test]
    fn says_why_a_command_didnt_run() {
        let reason =
            |message: &str, data: Value| reason(&Refusal { code: 4001, message: message.into(), data });
        let hint = json!({"reason": "unsupported_command", "detail": "Use a terminal."});
        assert_eq!(reason("unsupported_command", hint), "Use a terminal.");
        assert_eq!(reason("unsupported_command", json!({})), "Hermes can't run it here.");
        assert_eq!(reason("cwd_unavailable", json!({})), "The folder of this chat isn't there any more.");
        assert_eq!(reason("something new", json!({})), "something new.");
        assert_eq!(
            reason("invalid_params", json!({"detail": "No closing quote"})),
            "invalid_params. No closing quote."
        );
    }
}
