//! The dialog that says how to sign in again on the machine of Hermes, and has Hermes check whether that worked. The
//! app never runs the command itself, and doesn't type it: a terminal is one click away, where the user pastes it.

use super::{
    DEFAULT, Id, Known, OpenTerminal, Said, SignIns, State, check, name,
    replace::{self, Old, Step, is_replaceable, step},
};
use crate::{
    ask,
    chat::{code, code_box},
    ids::ProfileId,
    theme::{Theme, beside_text, icon_slot, loader, profile_hue, selectable},
};
use futures::future::join_all;
use gpui::{AnyElement, App, Context, Div, Entity, SharedString, Task, Window, div, prelude::*, rems};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    clipboard::Clipboard,
};
use std::collections::HashMap;

/// What came of the last check, if the sign-in doesn't work since.
#[derive(Clone, Debug, PartialEq)]
enum Outcome {
    Stale,
    Unreachable,
    Failed(SharedString),
}

/// What the dialog says below a command.
#[derive(Debug, PartialEq)]
enum Line {
    Plain(String),
    Good(String),
    Bad(String),
}

struct Renewal {
    sign_ins: Entity<SignIns>,
    name: SharedString,
    ids: Vec<Id>,
    outcomes: HashMap<Id, Outcome>,
    checking: Option<Task<()>>,
    /// What a new sign-in replaces, as far as Hermes said it.
    olds: HashMap<Id, Old>,
    asking: HashMap<Id, Task<()>>,
}

pub(super) fn open(
    machine: SharedString,
    provider: SharedString,
    profiles: Vec<ProfileId>,
    window: &mut Window,
    cx: &mut App,
) {
    let sign_ins = SignIns::of(cx);
    let name = name(&provider, cx);
    let title = format!("Renew the sign-in of {name}");
    let id = |profile| Id { machine: machine.clone(), provider: provider.clone(), profile };
    let ids = profiles.into_iter().map(id).collect();
    let renewal = cx.new(|cx| {
        cx.observe(&sign_ins, |_, _, cx| cx.notify()).detach();
        let (outcomes, olds, asking) = (HashMap::new(), HashMap::new(), HashMap::new());
        let mut renewal = Renewal { sign_ins, name, ids, outcomes, checking: None, olds, asking };
        renewal.open_ids(cx).into_iter().for_each(|id| renewal.ask(id, cx));
        renewal
    });
    ask::show(title, renewal, window, cx);
}

/// What is said about a sign-in, in one line, so that the buttons hardly move when it changes. What Hermes said last
/// counts more than the check before it.
fn line(state: Option<State>, detail: &str, outcome: Option<&Outcome>, name: &str) -> Option<Line> {
    let said = (!detail.is_empty()).then(|| format!("Hermes says: {detail}"));
    match (state, outcome) {
        (Some(State::Healthy), _) => Some(Line::Good("It works again.".into())),
        (Some(State::Absent), _) => Some(Line::Bad(format!("Hermes has no sign-in for {name} any more."))),
        (_, Some(Outcome::Stale)) => {
            let still = "It still doesn't work.";
            Some(Line::Bad(said.map_or(still.into(), |said| format!("{still} {said}"))))
        }
        (_, Some(Outcome::Unreachable)) => {
            Some(Line::Bad(format!("Hermes couldn't reach {name} to check. Try again in a moment.")))
        }
        (_, Some(Outcome::Failed(why))) => Some(Line::Bad(format!("Hermes couldn't check: {why}"))),
        (_, None) => said.map(Line::Plain),
    }
}

impl Renewal {
    fn known<'a>(&self, id: &Id, cx: &'a App) -> Option<&'a Known> {
        self.sign_ins.read(cx).book.known.get(id)
    }

    /// Those that don't work yet, as far as the app knows.
    fn open_ids(&self, cx: &App) -> Vec<Id> {
        let is_open = |id: &&Id| self.known(id, cx).is_none_or(|known| known.state != State::Healthy);
        self.ids.iter().filter(is_open).cloned().collect()
    }

    /// Asks which sign-ins the new one replaces, if the command can be one that does so.
    fn ask(&mut self, id: Id, cx: &mut Context<Self>) {
        self.olds.remove(&id);
        let is_replaceable = self.known(&id, cx).is_some_and(|known| is_replaceable(&known.command));
        let session = self.sign_ins.read(cx).machine(&id.machine).and_then(|it| it.session.clone());
        let Some(session) = session.filter(|_| is_replaceable) else { return };
        let timeout = cx.background_executor().timer(replace::PATIENCE);
        let key = id.clone();
        let asking = cx.spawn(async move |this, cx| {
            let old = replace::ask(session, &id.profile, timeout).await;
            this.update(cx, |this, cx| {
                this.asking.remove(&id);
                this.olds.insert(id, old);
                cx.notify();
            })
            .ok();
        });
        self.asking.insert(key, asking);
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        let ids = self.open_ids(cx);
        let machine = ids.first().and_then(|id| self.sign_ins.read(cx).machine(&id.machine));
        let Some(gateway) = machine.and_then(|machine| machine.gateway.clone()) else { return };
        self.outcomes.clear();
        let sign_ins = self.sign_ins.downgrade();
        self.checking = Some(cx.spawn(async move |this, cx| {
            let checks = ids.into_iter().map(|id| {
                let (sign_ins, gateway, mut cx) = (sign_ins.clone(), gateway.clone(), cx.clone());
                async move {
                    let outcome = match check(&sign_ins, &id, &gateway, &mut cx).await {
                        Ok(Some(Said::Stale)) => Some(Outcome::Stale),
                        Ok(Some(Said::Unreachable)) => Some(Outcome::Unreachable),
                        Ok(Some(Said::Healthy | Said::Absent)) => None,
                        Ok(None) => Some(Outcome::Failed("It gave no answer that the app knows.".into())),
                        Err(error) => Some(Outcome::Failed(format!("{error:#}").into())),
                    };
                    (id, outcome)
                }
            });
            let found = join_all(checks).await;
            this.update(cx, |this, cx| {
                this.checking = None;
                this.outcomes = found.into_iter().filter_map(|(id, it)| Some((id, it?))).collect();
                // The user may have changed the sign-ins of Hermes since.
                for id in this.open_ids(cx) {
                    if this.outcomes.get(&id) == Some(&Outcome::Stale) {
                        this.ask(id, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// A command with its button and what it does. If it can be one that replaces a sign-in, it always has the space of
    /// that, so that nothing moves when Hermes says which one.
    fn command(&self, index: usize, id: &Id, command: &str, theme: Theme, cx: &App) -> Div {
        let is_asking = self.asking.contains_key(id);
        let row = |text: AnyElement, copy: Div| {
            let copy = copy.flex_none();
            div().flex().items_center().gap_2().child(div().flex_1().min_w_0().child(text)).child(copy)
        };
        let below = || div().text_xs().text_color(theme.muted);
        let shown = (!is_asking).then(|| {
            let Step { command, note } = step(command, self.olds.get(id).unwrap_or(&Old::Unknown));
            let copy = Clipboard::new(("copy-command", index)).value(command.clone());
            let text = code(("command", index), command, theme, cx).into_any_element();
            let note = note.map(|note| below().child(selectable(("command-note", index), note)));
            div().flex().flex_col().gap_1().child(row(text, div().child(copy))).children(note)
        });
        if !is_replaceable(command) {
            return div().children(shown);
        }
        let Step { command, note } = step(command, &Old::These(vec!["000000".into()]));
        let sign = is_asking.then(|| {
            let sign = beside_text().child(loader(12., theme.accent));
            div().absolute().inset_0().px_2().flex().items_center().child(sign)
        });
        let text = code_box(theme, cx).relative().child(div().invisible().child(command)).children(sign);
        // Only the box is seen, and only while the app waits.
        let copy = div().invisible().child(Clipboard::new(("copy-space", index)));
        let space = div().flex().flex_col().gap_1();
        let space = space.child(row(text.into_any_element(), copy)).child(below().invisible().children(note));
        let cell = |it: Div| it.col_start(1).row_start(1).min_w_0();
        let space = cell(space).when(!is_asking, |it| it.invisible());
        div().grid().grid_cols(1).child(space).children(shown.map(cell))
    }

    /// Opens a terminal where the command belongs. It closes the dialog, which would be in front of it.
    fn terminal_button(&self, index: usize, id: &Id) -> Button {
        let (sign_ins, id) = (self.sign_ins.clone(), id.clone());
        let button = Button::new(("open-terminal", index)).xsmall().outline().label("Open terminal");
        button.on_click(move |_, window, cx| {
            window.close_dialog(cx);
            let Id { machine, provider, profile } = id.clone();
            sign_ins.update(cx, |_, cx| cx.emit(OpenTerminal { machine, profile, provider }));
        })
    }

    fn part(&self, index: usize, id: &Id, is_connected: bool, theme: Theme, cx: &App) -> Div {
        let known = self.known(id, cx);
        let profile = (self.ids.len() > 1 || &*id.profile != DEFAULT).then(|| {
            let color = theme.tag(profile_hue(&id.profile));
            div().min_w_0().truncate().text_xs().text_color(color).child(id.profile.text())
        });
        let command = known.map(|known| known.command.clone()).filter(|command| !command.is_empty());
        let has_command = command.is_some();
        let command = match command {
            Some(command) => self.command(index, id, &command, theme, cx),
            None => div().text_color(theme.muted).child("Hermes doesn't say which command renews it."),
        };
        let state = known.map(|known| known.state);
        let detail = known.map(|known| known.detail.clone()).unwrap_or_default();
        let outcome = self.outcomes.get(id).filter(|_| self.checking.is_none());
        let line = line(state, &detail, outcome, &self.name).map(|line| {
            let (icon, text) = match line {
                Line::Plain(text) => (None, text),
                Line::Good(text) => (Some((IconName::CircleCheck, theme.success)), text),
                Line::Bad(text) => (Some((IconName::TriangleAlert, theme.warning)), text),
            };
            let color = if icon.is_some() { theme.text } else { theme.muted };
            let icon = icon.map(|(icon, color)| {
                icon_slot().h(rems(1.)).child(Icon::new(icon).xsmall().text_color(color))
            });
            let text = div().flex_1().min_w_0().text_color(color).child(text);
            div().flex().gap_2().text_xs().children(icon).child(text)
        });
        let is_needed = has_command && is_connected && state != Some(State::Healthy);
        let button = is_needed.then(|| div().flex().py_1().child(self.terminal_button(index, id)));
        div().flex().flex_col().gap_1().children(profile).child(command).children(button).children(line)
    }
}

impl Render for Renewal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let machine = self.ids.first().and_then(|id| self.sign_ins.read(cx).machine(&id.machine));
        let is_connected = machine.is_some_and(|machine| machine.gateway.is_some());
        let machine = machine.map(|machine| format!("“{}”", machine.name));
        let machine = machine.unwrap_or_else(|| "the machine of Hermes".into());
        let what = if self.ids.len() > 1 { "these commands" } else { "this command" };
        let intro = format!(
            "Hermes couldn't renew it by itself. Run {what} in a terminal on {machine}, as the user that Hermes \
             runs as."
        );
        let is_done = self.open_ids(cx).is_empty();
        let is_checking = self.checking.is_some();
        let after = match () {
            _ if is_done => None,
            _ if !is_connected => Some(format!("{machine} isn't connected, so the app can't check it now.")),
            _ => Some(
                "Hermes notices the new sign-in by itself after a while, or at once if you check.".into(),
            ),
        };
        let parts =
            self.ids.iter().enumerate().map(|(index, id)| self.part(index, id, is_connected, theme, cx));
        let parts = parts.collect::<Vec<_>>();
        let sign = is_checking.then(|| beside_text().child(loader(12., theme.accent)));
        let close = Button::new("close").small().outline().label("Close");
        let close = close.on_click(|_, window, cx| window.close_dialog(cx));
        let again = (!is_done).then(|| {
            let label = if is_checking { "Checking" } else { "Check again" };
            let again = Button::new("check-again").small().primary().label(label);
            again
                .disabled(is_checking || !is_connected)
                .on_click(cx.listener(|this, _, _, cx| this.check(cx)))
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_2()
            .text_sm()
            .text_color(theme.text)
            .child(intro)
            .children(parts)
            // The buttons stay where they are when this goes.
            .child(div().min_h(rems(1.25)).text_xs().text_color(theme.muted).children(after))
            .child(
                div().flex().items_center().justify_end().gap_2().children(sign).child(close).children(again),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(state: State, outcome: Option<Outcome>) -> Option<Line> {
        line(Some(state), "No token", outcome.as_ref(), "Claude")
    }

    #[test]
    fn says_what_the_check_found() {
        assert_eq!(text(State::Stale, None), Some(Line::Plain("Hermes says: No token".into())));
        assert_eq!(line(Some(State::Stale), "", None, "Claude"), None);
        let still = Line::Bad("It still doesn't work. Hermes says: No token".into());
        assert_eq!(text(State::Stale, Some(Outcome::Stale)), Some(still));
        let unreachable = text(State::Stale, Some(Outcome::Unreachable));
        assert!(matches!(unreachable, Some(Line::Bad(text)) if text.contains("couldn't reach Claude")));
        let failed = text(State::Stale, Some(Outcome::Failed("No".into())));
        assert_eq!(failed, Some(Line::Bad("Hermes couldn't check: No".into())));
    }

    #[test]
    fn what_came_after_the_check_counts() {
        let good = Some(Line::Good("It works again.".into()));
        assert_eq!(text(State::Healthy, None), good);
        assert_eq!(text(State::Healthy, Some(Outcome::Stale)), good);
        assert!(matches!(text(State::Absent, Some(Outcome::Stale)), Some(Line::Bad(_))));
    }
}
