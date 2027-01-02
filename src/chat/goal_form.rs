//! The form that starts a goal or a loop. Each turn costs money, and Hermes goes on without asking. So nothing starts
//! without a click here, and never without a limit.

use super::{ChatEvent, ChatView, Loading, Phase, goal::read_owns};
use crate::{
    ask,
    gateway::{Gateway, is_refused},
    goal::{DAY, Kind, Owns, Start, span},
    theme::{Theme, beside_text, loader},
};
use gpui::{Context, Div, Entity, SharedString, WeakEntity, Window, div, prelude::*, rems};
use gpui_kit::component::{
    Disableable, Selectable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    input::{InputEvent, Textarea, TextareaState},
};
use serde_json::{Value, json};
use std::sync::Arc;

const TITLE: &str = "Set a goal or loop";
const HAS_ONE: &str = "This chat has one already. Stop that first.";

/// The limits to choose from, in turns or runs. Without one, Hermes takes 250 turns.
const LIMITS: [u64; 4] = [5, 10, 20, 50];

/// The pauses between two runs to choose from, in seconds.
const PAUSES: [u64; 5] = [5 * 60, 15 * 60, 30 * 60, 60 * 60, DAY];

/// What can be said about a try to start one.
enum Failure {
    /// Nothing is there.
    Nothing(String),
    /// Something can be there, but no turn runs because of it.
    Unsure(String),
}

pub struct GoalForm {
    chat: WeakEntity<ChatView>,
    text: Entity<TextareaState>,
    kind: Kind,
    limit: u64,
    every: u64,
    is_starting: bool,
    /// It has started, so the dialog closes if it is still open.
    is_done: bool,
    error: Option<SharedString>,
}

impl GoalForm {
    fn new(chat: WeakEntity<ChatView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| TextareaState::new(window, cx).auto_grow(4, 10));
        cx.subscribe_in(&text, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.error = None;
                cx.notify();
            }
        })
        .detach();
        if let Some(chat) = chat.upgrade() {
            // It can start only while Hermes does nothing in the chat.
            cx.observe(&chat, |_, _, cx| cx.notify()).detach();
        }
        Self {
            chat,
            text,
            kind: Kind::Goal,
            limit: 10,
            every: PAUSES[1],
            is_starting: false,
            is_done: false,
            error: None,
        }
    }

    /// Puts words before what is there, with the cursor at the end.
    fn fill(&mut self, kind: Kind, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind;
        let text = filled(words, &self.text.read(cx).value());
        self.text.update(cx, |field, cx| {
            let end = text.len();
            field.set_value(text, window, cx);
            field.set_selected_range(end..end, cx);
        });
    }

    fn start(&self, cx: &gpui::App) -> Start {
        let text = self.text.read(cx).value().trim().to_owned();
        match self.kind {
            Kind::Goal => Start::Goal { text, turns: self.limit },
            _ => Start::Loop { text, every: self.every, runs: self.limit },
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.start(cx);
        let Some(chat) = self.chat.upgrade().filter(|_| !self.is_starting && start.problem().is_none())
        else {
            return;
        };
        if chat.read(cx).why_no_goal().is_some() {
            return;
        }
        self.is_starting = true;
        self.error = None;
        cx.notify();
        let form = cx.entity();
        // The chat is told after this, since it changes the form.
        window.defer(cx, move |window, cx| {
            chat.update(cx, |chat, cx| chat.start_own(start, form, window, cx));
        });
    }

    fn choices(
        &self,
        name: &'static str,
        all: &[u64],
        current: u64,
        label: fn(u64) -> String,
        choose: fn(&mut Self, u64),
        cx: &mut Context<Self>,
    ) -> Div {
        let buttons = all.iter().map(|value| {
            let value = *value;
            let button = Button::new((name, value as usize)).small().outline().label(label(value));
            let button = button.selected(value == current).toggled(value == current);
            button.disabled(self.is_starting).on_click(cx.listener(move |this, _, _, cx| {
                choose(this, value);
                cx.notify();
            }))
        });
        div().flex().flex_wrap().gap_1().children(buttons.collect::<Vec<_>>())
    }
}

impl Render for GoalForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.is_done {
            // Only a form that is open is drawn, so no other dialog is closed instead. The question whether to close
            // the app can be above it, and has nothing to ask any more. Then the form is drawn again after that.
            window.defer(cx, |window, cx| window.close_dialog(cx));
        }
        let theme = Theme::of(cx);
        let is_goal = self.kind == Kind::Goal;
        let small = |text: &'static str| div().text_xs().text_color(theme.muted).child(text);
        let field = |label: &'static str| div().flex().flex_col().gap_1().child(small(label));
        let kinds =
            [(Kind::Goal, "Until it is done"), (Kind::Loop, "Again and again")].map(|(kind, label)| {
                let button = Button::new(label).small().outline().label(label).selected(self.kind == kind);
                button.toggled(self.kind == kind).disabled(self.is_starting).on_click(cx.listener(
                    move |this, _, _, cx| {
                        (this.kind, this.error) = (kind, None);
                        cx.notify();
                    },
                ))
            });
        let label = if is_goal { "What has to be true at the end" } else { "What Hermes does each time" };
        let text = field(label).child(Textarea::new(&self.text).disabled(self.is_starting));
        let every = (!is_goal).then(|| {
            let label = |seconds| if seconds == DAY { "1 day".into() } else { span(seconds) };
            field("The pause after each run").child(self.choices(
                "every",
                &PAUSES,
                self.every,
                label,
                |this, it| this.every = it,
                cx,
            ))
        });
        let limit = field(if is_goal { "Turn limit" } else { "Run limit" });
        let choose = |this: &mut Self, it| this.limit = it;
        let limit = limit.child(self.choices("limit", &LIMITS, self.limit, |it| it.to_string(), choose, cx));
        let about = match is_goal {
            true => format!(
                "Hermes begins at once and goes on without asking you, for up to {} turns. After each one, another \
                 model checks whether the goal is reached. All of that uses your plan.",
                self.limit
            ),
            false => format!(
                "The first run begins at once, and the next ones without asking you, {} in all. Each one uses your \
                 plan. It goes on when this app is closed.",
                self.limit
            ),
        };
        let about = format!("{about} You can pause and stop it above the message box.");
        let start = self.start(cx);
        let problem = start.problem();
        let why_not = self.chat.upgrade().and_then(|chat| chat.read(cx).why_no_goal());
        let can_start = problem.is_none() && why_not.is_none() && !self.is_starting;
        let hint = why_not.filter(|_| !self.is_starting).or(problem).filter(|it| !it.is_empty());
        let sign = self.is_starting.then(|| beside_text().child(loader(12., theme.accent)));
        let cancel = Button::new("cancel-goal").small().outline().label("Cancel").disabled(self.is_starting);
        let cancel = cancel.on_click(|_, window, cx| window.close_dialog(cx));
        let agree = if is_goal { "Start the goal" } else { "Start the loop" };
        let start = Button::new("start-goal").small().primary().label(agree).disabled(!can_start);
        let start = start.on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_2()
            .text_sm()
            .text_color(theme.text)
            .child(div().flex().flex_wrap().gap_1().children(kinds))
            .child(text)
            .children(every)
            .child(limit)
            .child(div().text_xs().text_color(theme.muted).child(about))
            .children(self.error.clone().map(|error| div().text_xs().text_color(theme.error).child(error)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .children(hint.map(|hint| small(hint).flex_1().min_w(rems(10.))))
                    .children(sign)
                    .child(cancel)
                    .child(start),
            )
    }
}

impl ChatView {
    /// Whether the menu of the chat has a way to start one. An older Hermes can't do it, and a new chat isn't there yet.
    pub fn can_offer_goal(&self) -> bool {
        self.goals.is_known() && !self.key.is_new() && !self.is_closed()
    }

    /// Why nothing can start now. Hermes would refuse some of it, and take other things for a part of the goal.
    fn why_no_goal(&self) -> Option<&'static str> {
        let transcript = &self.transcript;
        match () {
            _ if self.gateway.is_none() || self.loading != Loading::Done => Some("Hermes isn't connected."),
            _ if self.goals.open().is_some() => Some(HAS_ONE),
            _ if !transcript.prompts.is_empty() => Some("Hermes waits for your answer in this chat."),
            _ if transcript.phase != Phase::Idle
                || transcript.lost.is_some()
                || !transcript.queued.is_empty()
                || self.sending > 0
                || self.context.is_compressing() =>
            {
                Some("Hermes still works in this chat. Start it after that.")
            }
            _ if self.is_preparing || self.has_no_answer || self.editing.is_some() => {
                Some("Finish the message that you change first.")
            }
            _ => None,
        }
    }

    fn goal_form(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<GoalForm> {
        let chat = cx.weak_entity();
        self.goals.form.get_or_insert_with(|| cx.new(|cx| GoalForm::new(chat, window, cx))).clone()
    }

    /// Opens the form with the words of `/goal` or `/loop`, or says why it can't. Nothing starts by that.
    pub(super) fn fill_goal_form(
        &mut self,
        kind: Kind,
        words: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        match () {
            _ if !self.can_offer_goal() => return Err("This Hermes can't set a goal or loop in this chat."),
            _ if self.goals.is_starting => return Err("This chat is just starting one."),
            _ if self.goals.open().is_some() => return Err(HAS_ONE),
            _ => {}
        }
        self.goal_form(window, cx).update(cx, |form, cx| form.fill(kind, words, window, cx));
        self.open_goal_form(window, cx);
        Ok(())
    }

    /// What the user wrote in the form and didn't start, for when the chat is left.
    pub(super) fn goal_draft(&self, cx: &gpui::App) -> Option<(Kind, String)> {
        // One that is being made isn't a draft.
        let form = self.goals.form.as_ref().filter(|_| !self.goals.is_starting)?.read(cx);
        let words = form.text.read(cx).value().trim().to_owned();
        (!words.is_empty()).then_some((form.kind, words))
    }

    pub(super) fn set_goal_draft(
        &mut self,
        draft: Option<(Kind, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((kind, words)) = draft {
            self.goal_form(window, cx).update(cx, |form, cx| form.fill(kind, &words, window, cx));
        }
    }

    pub fn open_goal_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.goal_form(window, cx);
        form.update(cx, |form, _| {
            if !form.is_starting {
                form.error = None;
            }
        });
        ask::show(TITLE, form.clone(), window, cx);
        form.update(cx, |form, cx| form.text.update(cx, |text, cx| text.focus(window, cx)));
    }

    /// Makes the goal or loop, and sends the first turn of a goal, once. The form stays with its text until that is
    /// sure.
    fn start_own(
        &mut self,
        start: Start,
        form: Entity<GoalForm>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let gateway = self.gateway.clone().filter(|_| self.why_no_goal().is_none());
        let Some(gateway) = gateway else {
            return form.update(cx, |form, cx| {
                form.is_starting = false;
                cx.notify();
            });
        };
        self.goals.is_starting = true;
        let params = self.params(json!({}));
        let kind = if matches!(start, Start::Goal { .. }) { Kind::Goal } else { Kind::Loop };
        // It is followed as long as this goes on, also if the user leaves the chat meanwhile.
        let subscription = self.subscription.clone();
        cx.spawn_in(window, async move |this, cx| {
            let making = {
                let (gateway, params, start) = (gateway.clone(), params.clone(), start.clone());
                cx.background_spawn(async move { make(&gateway, &params, &start).await })
            };
            let mut result = making.await;
            if let (Ok(_), Start::Goal { text, .. }) = (&result, &start) {
                let sent = this.update_in(cx, |this, window, cx| this.send_goal(&gateway, text, window, cx));
                if !matches!(sent, Ok(true)) {
                    // The user left the chat, so nothing runs, and nothing may be left that would.
                    result = Err(take_back(&gateway, &params, "The chat was closed.").await);
                }
            }
            drop(subscription);
            this.update_in(cx, |this, window, cx| {
                this.goals.is_starting = false;
                let is_made = result.is_ok();
                match result {
                    Ok(owns) => {
                        this.take_owns(owns, cx);
                        this.goals.form = None;
                        cx.emit(ChatEvent::Sent);
                    }
                    Err(failure) => {
                        let error = match failure {
                            Failure::Nothing(why) => {
                                this.goals.owns.forget(kind);
                                format!("Nothing was started. {why}")
                            }
                            Failure::Unsure(why) => why,
                        };
                        form.update(cx, |form, cx| {
                            (form.is_starting, form.error) = (false, Some(error.into()));
                            cx.notify();
                        });
                        if !window.has_active_dialog(cx) {
                            // The user closed it, and has to know that it didn't work.
                            ask::show(TITLE, form.clone(), window, cx);
                        }
                    }
                }
                if is_made {
                    form.update(cx, |form, cx| {
                        form.is_done = true;
                        cx.notify();
                    });
                }
                this.read_goals(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Sends the words of a goal that Hermes has now, as a message of the user. Returns whether the chat could.
    fn send_goal(
        &mut self,
        gateway: &Arc<Gateway>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.gateway.as_ref().is_none_or(|it| !Arc::ptr_eq(it, gateway)) || self.session.is_none() {
            return false;
        }
        // What waits in the message box isn't a part of it.
        let (files, quote) =
            ((std::mem::take(&mut self.attachments), std::mem::take(&mut self.kept)), self.quote.take());
        self.send(text.to_owned(), window, cx);
        ((self.attachments, self.kept), self.quote) = (files, quote);
        true
    }
}

/// The text of the form after a command with these words. What the user wrote there before stays.
fn filled(words: &str, before: &str) -> String {
    match (words.trim(), before.trim()) {
        (words, before) if words.is_empty() || words == before => before.to_owned(),
        (words, "") => words.to_owned(),
        (words, before) => format!("{words}\n\n{before}"),
    }
}

/// Has Hermes make it, and returns what the chat has then. Only a loop begins by this alone.
async fn make(gateway: &Gateway, params: &Value, start: &Start) -> Result<Owns, Failure> {
    let with = |more: Value| {
        let mut params = params.clone();
        for (key, value) in more.as_object().into_iter().flatten() {
            params[key] = value.clone();
        }
        params
    };
    let run =
        |name: &str, arg: &str| gateway.call("command.dispatch", with(json!({"name": name, "arg": arg})));
    let (name, arg) = start.command();
    let answer = match run(name, &arg).await {
        Ok(answer) => Some(answer),
        Err(error) if is_refused(&error) => return Err(Failure::Nothing(format!("Hermes says: {error}"))),
        Err(_) => None,
    };
    let said = answer.as_ref().and_then(|it| it["output"].as_str()).unwrap_or_default();
    let said = said.lines().next().unwrap_or_default().trim().to_owned();
    if let Start::Goal { turns, .. } = start {
        match &answer {
            Some(answer) if answer["type"] != "send" => {
                return Err(Failure::Nothing(format!("Hermes says: {said}")));
            }
            Some(_) => {}
            None => return Err(take_back(gateway, params, "Hermes didn't answer.").await),
        }
        // Hermes takes the limit only for a goal that is there. No turn runs before the app sends it.
        if run(name, &format!("continue {turns}")).await.is_err() {
            return Err(take_back(gateway, params, "Hermes didn't take the limit.").await);
        }
    }
    // Its answers are words for a person, so what the chat has now counts.
    let owns = read_owns(gateway, params.clone()).await.ok().flatten();
    match (start, owns) {
        (Start::Goal { turns, .. }, Some(owns)) => match owns.get(Kind::Goal) {
            Some(goal) if goal.is_on() && goal.most == Some(*turns) && goal.count == 0 => Ok(owns),
            _ => Err(take_back(gateway, params, "Hermes didn't take the limit.").await),
        },
        (Start::Goal { .. }, None) => Err(take_back(gateway, params, "Hermes didn't answer.").await),
        (Start::Loop { .. }, Some(owns)) if owns.get(Kind::Loop).is_some_and(|it| !it.is_over()) => Ok(owns),
        (Start::Loop { .. }, Some(_)) => Err(Failure::Nothing(match said.is_empty() {
            true => "Hermes didn't take the loop.".into(),
            false => format!("Hermes says: {said}"),
        })),
        (Start::Loop { .. }, None) => Err(Failure::Unsure(
            "Hermes didn't say whether the loop runs. Look above the message box before you try again."
                .into(),
        )),
    }
}

/// Takes back a goal that no turn runs for, since it isn't as the user wanted it.
async fn take_back(gateway: &Gateway, params: &Value, why: &str) -> Failure {
    let mut params = params.clone();
    params["action"] = Kind::Goal.ending().into();
    match gateway.call("session.control", params).await {
        Ok(_) => Failure::Nothing(why.into()),
        Err(_) => Failure::Unsure(format!(
            "{why} Nothing runs, but the chat may have the goal now, without your limit. Then it stands above the \
             message box. Stop it there before you write something."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_loses_nothing_of_the_form() {
        assert_eq!(filled(" Tidy up ", ""), "Tidy up");
        assert_eq!(filled("", "Tidy up"), "Tidy up");
        assert_eq!(filled("Tidy up", "Tidy up\n"), "Tidy up", "it was sent twice");
        assert_eq!(filled("Tidy up", "Look"), "Tidy up\n\nLook");
    }
}
