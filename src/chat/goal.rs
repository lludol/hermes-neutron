//! The line above the message box that says that Hermes goes on by itself, with a goal or a loop, and lets the user pause
//! or stop that. How one starts is in `goal_form`.
//!
//! Hermes keeps both, and goes on with them also if no app is open. So the app never sends a turn by itself, except for
//! the one that a click on “Resume” is for: Hermes gives its words, and waits for an app to send them.

use super::{
    ChatEvent, ChatView, Phase, Status,
    goal_form::GoalForm,
    guard::{Look, guard},
};
use crate::{
    gateway::{self, Gateway, Refusal, is_refused},
    goal::{Act, Kind, Own, Owns, State, Why},
    ids::SubmissionId,
    theme::{Theme, icon_slot, repeat_icon, target_icon, title_tooltip},
    transcript::Event,
};
use anyhow::Result;
use gpui::{AnyElement, ClickEvent, Context, Div, Entity, SharedString, Task, Window, div, prelude::*, rems};
use gpui_kit::component::{Disableable, Icon, IconName, Sizable, button::Button};
use serde_json::{Value, json};
use std::time::Duration;

/// After a turn, Hermes asks a model whether the goal is reached, which takes a few seconds. If nothing comes for this
/// long, nothing does.
const PATIENCE: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(super) struct Goals {
    pub owns: Owns,
    /// Hermes knows what this is, and said what the chat has.
    is_known: bool,
    /// Counts what Hermes told, so that an older answer doesn't replace it.
    told: usize,
    reading: Option<Task<()>>,
    /// What the user has just clicked, until Hermes answers.
    acting: Option<(Kind, Act)>,
    /// Why that didn't work, and what it was, since it can still turn out to have worked.
    error: Option<(Kind, Act, SharedString)>,
    /// Hermes looks whether the goal is reached, and may begin the next turn any moment.
    checking: Option<Task<()>>,
    /// One is being made. What the user wrote for it, and its limit, could be lost with the app.
    pub is_starting: bool,
    /// The form for a new one. It stays with what the user wrote, also after the dialog is closed.
    pub form: Option<Entity<GoalForm>>,
}

impl Goals {
    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref().map(|it| &it.2)
    }

    /// Hermes can do this.
    pub fn is_known(&self) -> bool {
        self.is_known
    }

    /// Whether Hermes looks if the goal is reached. Between two turns nothing else says that it works.
    pub fn is_checking(&self) -> bool {
        self.checking.is_some() && self.owns.has_active_goal()
    }

    /// Whether another turn comes after this one.
    pub fn goes_on(&self) -> bool {
        self.owns.has_active_goal()
    }

    pub fn open(&self) -> Option<&Own> {
        self.owns.open()
    }

    /// Forgets all but what the user wrote, since the chat gets no events any more.
    pub fn clear(&mut self) {
        let (form, told, is_starting) = (self.form.take(), self.told + 1, self.is_starting);
        *self = Self { form, told, is_starting, ..Self::default() };
    }

    /// Whether a goal or a loop is being changed, which can take several calls.
    pub fn is_acting(&self) -> bool {
        self.acting.is_some()
    }

    /// Nothing is known to go on without a connection.
    pub fn disconnected(&mut self) {
        (self.reading, self.checking, self.acting) = (None, None, None);
    }
}

/// Asks what Hermes has for a chat.
pub(super) async fn read_owns(gateway: &Gateway, params: Value) -> Result<Option<Owns>> {
    Ok(Owns::parse(&gateway.call("session.control.read", params).await?))
}

impl ChatView {
    /// Asks what the chat has, after it was read. An older Hermes doesn't know the question, and then nothing is shown
    /// or offered.
    pub(super) fn read_goals(&mut self, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone().filter(|_| !self.key.is_new()) else { return };
        let (params, told) = (self.params(json!({})), self.goals.told);
        self.goals.reading = Some(cx.spawn(async move |this, cx| {
            let answer = read_owns(&gateway, params).await;
            this.update(cx, |this, cx| {
                this.goals.reading = None;
                match answer {
                    Ok(Some(owns)) if this.goals.told == told => this.take_owns(owns, cx),
                    Ok(_) => {}
                    Err(error) if gateway::is_unknown(&error) => this.goals.is_known = false,
                    // What was known before may be wrong now, and to stop it still works.
                    Err(_) => {}
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Follows an event, after the transcript did.
    pub(super) fn follow_goals(&mut self, event: &Event, cx: &mut Context<Self>) {
        if let Some(owns) = Owns::of_event(event) {
            let went_on = self.goals.goes_on();
            self.goals.told += 1;
            self.take_owns(owns, cx);
            if self.transcript.phase == Phase::Idle && (!went_on || self.goals.checking.is_some()) {
                self.expect_turn(cx);
            }
        }
        // Hermes doesn't look at a turn that failed or was stopped, and goes on only after the next one.
        match event.kind.as_str() {
            "message.complete" if event.payload["status"] == "complete" => self.expect_turn(cx),
            "message.start" | "message.complete" | "error" => self.goals.checking = None,
            _ => {}
        }
    }

    pub(super) fn take_owns(&mut self, owns: Owns, cx: &mut Context<Self>) {
        let went_on = self.goals.goes_on();
        self.goals.is_known = true;
        self.goals.owns.update(owns);
        let owns = &self.goals.owns;
        // It has worked after all.
        self.goals.error.take_if(|(kind, act, _)| match (owns.get(*kind), act) {
            (None, _) => true,
            (Some(own), Act::Pause) => !own.is_on(),
            (Some(own), Act::Resume) => own.is_on(),
            (Some(own), Act::End) => own.is_over(),
        });
        if !self.goals.goes_on() {
            self.goals.checking = None;
            if went_on && self.transcript.phase == Phase::Idle && self.goals.acting.is_none() {
                // All its turns together are what the user waits for.
                let needs_user = self.goals.owns.get(Kind::Goal).is_some_and(Own::needs_user);
                cx.emit(if needs_user { ChatEvent::Asks } else { ChatEvent::Finished });
            }
        }
        cx.notify();
    }

    /// Hermes looks at the turn, or begins the next one.
    fn expect_turn(&mut self, cx: &mut Context<Self>) {
        if !self.goals.goes_on() {
            return;
        }
        self.goals.checking = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            this.update(cx, |this, cx| {
                this.goals.checking = None;
                cx.emit(ChatEvent::Changed);
                cx.notify();
            })
            .ok();
        }));
    }

    fn act_on_goal(&mut self, kind: Kind, act: Act, cx: &mut Context<Self>) {
        let Some(own) = self.goals.owns.get(kind) else { return };
        if own.state == State::Stopped {
            // Hermes doesn't have it any more.
            self.goals.owns.put_away(Some(kind));
            return cx.notify();
        }
        let can_act = self.goals.acting.is_none() && (act != Act::End || self.goals.owns.can_end(kind));
        let Some(gateway) = self.gateway.clone().filter(|_| can_act) else { return };
        // The turn that runs belongs to it, so that ends too.
        let has_turn = act == Act::End && self.runs_for(own);
        self.goals.acting = Some((kind, act));
        self.goals.error = None;
        let params = self.params(json!({"action": act.action(kind)}));
        let resumes_goal = (kind, act) == (Kind::Goal, Act::Resume);
        let submit = resumes_goal.then(|| self.params(json!({"display_kind": "hidden"})));
        let asking = cx.background_spawn(async move {
            let answer = gateway.call("session.control", params).await?;
            let submitted = match submit {
                Some(submit) => go_on(&gateway, &answer, submit).await,
                None => Ok(()),
            };
            anyhow::Ok((Owns::parse(&answer), submitted))
        });
        cx.spawn(async move |this, cx| {
            let result = asking.await;
            this.update(cx, |this, cx| {
                this.goals.acting = None;
                let problem = match result {
                    Ok((owns, submitted)) => {
                        if let Some(owns) = owns {
                            this.goals.told += 1;
                            this.goals.acting = Some((kind, act));
                            this.take_owns(owns, cx);
                            this.goals.acting = None;
                        }
                        match submitted {
                            Ok(()) if resumes_goal => {
                                this.expect_turn(cx);
                                None
                            }
                            Ok(()) => None,
                            Err(error) if is_refused(&error) => Some(format!("Hermes didn't go on. {error}")),
                            Err(error) => Some(format!(
                                "Hermes didn't say whether it goes on. Look before you try again. {error}"
                            )),
                        }
                    }
                    Err(error) => Some(what_failed(kind, act, &error)),
                };
                if let Some(problem) = problem {
                    this.goals.error = Some((kind, act, problem.into()));
                    // It can have worked, so look at what is true, and never do it again.
                    this.read_goals(cx);
                }
                cx.emit(ChatEvent::Changed);
                cx.notify();
            })
            .ok();
        })
        .detach();
        if has_turn {
            // It doesn't matter which of the two comes first, since a turn that was stopped has no next one.
            self.stop(cx);
        }
        cx.notify();
    }

    /// Whether nothing runs, and nothing is known to follow for a goal.
    fn is_stuck(&self) -> bool {
        self.transcript.phase == Phase::Idle
            && !self.goals.is_checking()
            && !self.transcript.has_next()
            && !self.has_subagents()
    }

    /// Whether subagents work. Hermes holds a goal until it has their results, and then goes on with it by itself.
    fn has_subagents(&self) -> bool {
        self.background.status() == Status::Working
    }

    /// Whether the running turn is one of this goal or loop, and not the answer to something else.
    fn runs_for(&self, own: &Own) -> bool {
        self.transcript.phase == Phase::Working
            && own.is_on()
            && match own.kind {
                // Each turn counts for the goal, also one that answers the user.
                Kind::Goal => own.state == State::On,
                // A run can wait for the end of an answer to the user.
                _ => self.transcript.is_run,
            }
    }

    /// What goes on by itself, right above the message box, so that nobody writes there without knowing of it. It stays
    /// in a low tile too.
    pub(super) fn goal_lines(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let owns = self.goals.owns.all().iter();
        owns.map(|own| self.goal_line(own, theme, window, cx).into_any_element()).collect()
    }

    fn goal_line(&self, own: &Own, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let kind = own.kind;
        let phase = self.transcript.phase;
        let is_stuck = self.is_stuck();
        let is_asking = own.state == State::On && kind == Kind::Goal && !self.transcript.prompts.is_empty();
        let is_held = own.state == State::On
            && kind == Kind::Goal
            && phase == Phase::Idle
            && !self.transcript.has_next()
            && self.has_subagents();
        let words = SharedString::from(match () {
            _ if is_asking => "Goes on after your answer".into(),
            _ if is_held => "Goes on once its subagents are done".into(),
            _ => own.words(phase == Phase::Working, is_stuck),
        });
        let progress = own.progress(phase == Phase::Working);
        let (icon, color) = match &own.state {
            State::Paused(Why::NeedsUser(_)) => (Icon::new(IconName::Bell), theme.warning),
            State::Done(_) => (Icon::new(IconName::Check), theme.success),
            state => {
                let icon = if kind == Kind::Goal { target_icon() } else { repeat_icon() };
                let is_on = matches!(state, State::On) && !(kind == Kind::Goal && is_stuck);
                (icon, if is_on { theme.accent } else { theme.muted })
            }
        };
        let title = SharedString::from(own.text.clone());
        let hint = match own.state {
            State::Paused(Why::NeedsUser(_)) => {
                format!("{title}\n\n{words}\n\nHermes looks at your answer, and goes on if that is enough.")
            }
            State::On if !(kind == Kind::Goal && is_stuck) => format!(
                "{title}\n\n{words}. Your messages come in between, and if Hermes asks something, it waits for you."
            ),
            _ => format!("{title}\n\n{words}"),
        };
        let words_color = if own.needs_user() { theme.warning } else { theme.muted };
        let text = div()
            .flex_1()
            .min_w(rems(8.))
            .flex()
            .gap_2()
            .child(icon_slot().h(rems(1.25)).child(icon.xsmall().text_color(color)));
        let text =
            text.child(
                div()
                    .id(SharedString::from(format!("{}-text", kind.name())))
                    .flex_1()
                    .min_w_0()
                    .tooltip(title_tooltip(hint.into()))
                    .child(div().h(rems(1.25)).flex().items_center().text_color(theme.text).child(
                        div().min_w_0().truncate().child(SharedString::from(
                            own.text.lines().next().unwrap_or_default().to_owned(),
                        )),
                    ))
                    .child(
                        div()
                            .h(rems(1.25))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_none().child(progress))
                            .child(div().min_w_0().truncate().text_color(words_color).child(words)),
                    ),
            );
        div()
            .flex_none()
            .flex()
            // In a narrow tile, the buttons go below the text, which would have no space beside them.
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .gap_y_1()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.panel)
            .text_xs()
            .text_color(theme.muted)
            .child(text)
            .child(self.goal_buttons(own, window, cx))
    }

    fn goal_buttons(&self, own: &Own, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let kind = own.kind;
        let buttons = div().flex().flex_none().ml_auto().gap_2();
        let is_known_here = own.state == State::Stopped;
        let can_act = (self.is_live() || is_known_here) && self.goals.acting.is_none();
        let acting = self.goals.acting.filter(|it| it.0 == kind).map(|it| it.1);
        let phase = self.transcript.phase;
        let has_turn = self.runs_for(own);
        // With a goal that nothing follows on, there is nothing to pause.
        let is_stuck = self.is_stuck();
        // Another button can come under the pointer, and one of them costs money.
        let mut button = |act: Act, label: &'static str, tooltip: SharedString, is_enabled: bool| {
            let id = SharedString::from(format!("{}-{act:?}", kind.name()));
            let look = Look::follow(id.clone(), window, cx);
            let button = Button::new(id).xsmall().outline().label(label).tooltip(tooltip);
            let button = button.disabled(!can_act || !is_enabled).on_click(cx.listener(
                move |this, click: &ClickEvent, _, cx| {
                    if click.click_count() <= 1 {
                        this.act_on_goal(kind, act, cx);
                    }
                },
            ));
            guard(div().child(button), &look)
        };
        if own.is_over() {
            let can_end = self.goals.owns.can_end(kind);
            let tooltip = match can_end {
                true => "Put this line away",
                false => "Stop the heartbeat first. Until then, Hermes would end that instead.",
            };
            return buttons.child(button(Act::End, "Dismiss", tooltip.into(), can_end));
        }
        let first = if own.is_on() && !(own.state == State::On && kind == Kind::Goal && is_stuck) {
            let label = if acting == Some(Act::Pause) { "Pausing" } else { "Pause" };
            let tooltip = match (has_turn, kind) {
                (true, Kind::Goal) => "Hermes ends this turn, and then waits for you",
                (true, _) => "Hermes ends this run, and then waits for you",
                (false, _) => "Nothing more starts until you resume it",
            };
            button(Act::Pause, label, tooltip.into(), true)
        } else {
            let label = if acting == Some(Act::Resume) { "Resuming" } else { "Resume" };
            let is_free = phase == Phase::Idle && !self.transcript.has_next() && self.sending == 0;
            let tooltip = match kind == Kind::Goal && !is_free {
                true => "It can go on once Hermes has nothing else to do here".into(),
                false => own.what_resumes(),
            };
            button(Act::Resume, label, tooltip.into(), kind != Kind::Goal || is_free)
        };
        let buttons = buttons.child(first);
        let label = if acting == Some(Act::End) { "Stopping" } else { "Stop" };
        let tooltip = match has_turn {
            true => format!("Ends the {} and what Hermes does now", kind.name()),
            false => format!("Ends the {}", kind.name()),
        };
        buttons.child(button(Act::End, label, tooltip.into(), true))
    }
}

/// Sends the turn that Hermes wants to go on with, once. If it isn't clear whether it arrived, it is never sent again.
async fn go_on(gateway: &Gateway, answer: &Value, mut submit: Value) -> Result<()> {
    let words = answer["dispatch"]["message"].as_str().filter(|_| answer["dispatch"]["type"] == "send");
    let Some(words) = words else {
        let why = answer["dispatch"]["output"].as_str().unwrap_or_default().trim().to_owned();
        return Err(Refusal { code: 0, message: why, data: Value::Null }.into());
    };
    submit["text"] = words.into();
    submit["submission_id"] = json!(SubmissionId::new(uuid::Uuid::new_v4().to_string()));
    if let Some(token) = answer["goal_resume"].as_str() {
        // With this, Hermes drops it if the goal was changed before its turn comes.
        submit["goal_resume"] = token.into();
    }
    gateway.call("prompt.submit", submit).await.map(|_| ())
}

fn what_failed(kind: Kind, act: Act, error: &anyhow::Error) -> String {
    let name = kind.name();
    let (what, done) = match act {
        Act::Pause => ("pause", "paused"),
        Act::Resume => ("resume", "resumed"),
        Act::End => ("stop", "stopped"),
    };
    match is_refused(error) {
        true => format!("Couldn't {what} the {name}. {error}"),
        false => format!("Hermes didn't say whether the {name} is {done}. {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    #[test]
    fn says_what_is_not_sure() {
        let refused = Refusal { code: 4001, message: "not_found".into(), data: Value::Null }.into();
        assert_eq!(what_failed(Kind::Goal, Act::End, &refused), "Couldn't stop the goal. not_found");
        assert_eq!(
            what_failed(Kind::Loop, Act::Pause, &anyhow!("Hermes doesn't answer.")),
            "Hermes didn't say whether the loop is paused. Hermes doesn't answer."
        );
    }
}
