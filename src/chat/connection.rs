//! The card on which the user connects the apps that Hermes asks for, and agrees to install or change a server, a plugin or a
//! skill. Hermes has the state of all of it, and says it anew after each change: `transcript::connection`.
//!
//! What the user types there stays in `secret::Values`, until it goes out or isn't needed any more.

use super::{
    ChatView,
    cards::{Asking, card_button, card_buttons, card_parts, card_title},
    code,
    guard::LOOK,
};
use crate::{
    ago::{time_of_day, user_zone},
    effect,
    gateway::is_refused,
    ids::RequestId,
    secret::Values,
    theme::{Theme, clock_icon, icon_slot, loader, selectable},
    transcript::{Action, Answer, Connection, Kind, State, Step, Target, answer, go_on},
};
use gpui::{AnyElement, Context, Div, Entity, SharedString, Window, div, prelude::*, px, rems};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
};
use jiff::Timestamp;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

const LOST: &str = "Hermes doesn't have your answer. You can send it again.";
const UNSURE: &str = "Hermes doesn't say whether it has your answer.";

/// What the user did on the card, as long as Hermes waits.
#[derive(Default)]
pub(super) struct Connecting {
    /// The question that it is about.
    id: Option<RequestId>,
    /// Which state the card shows, and since when.
    shown: Option<(u64, Instant)>,
    sent: Sent,
    /// The links that the user opened.
    opened: HashSet<String>,
    trip: Trip,
    values: HashMap<String, Entity<Values>>,
    error: Option<SharedString>,
    /// Hermes was asked how it is, and didn't answer.
    is_unsure: bool,
}

/// The answers that went out, by the name of their target, or without one for the end of the whole question. Hermes gets
/// each once. The next one can go out when Hermes says something new about it.
#[derive(Default)]
struct Sent(HashMap<Option<String>, Out>);

struct Out {
    /// The state that the user saw.
    seq: u64,
    /// Hermes didn't take or refuse it yet.
    is_going: bool,
}

impl Sent {
    fn holds(&self, target: Option<&str>, seq: u64) -> bool {
        let is_held = |out: &Out| out.is_going || seq <= out.seq;
        let own = self.0.iter().filter(|(name, _)| name.is_none() || name.as_deref() == target);
        own.map(|(_, out)| out).any(is_held)
    }

    /// Whether an answer may go out. From then on it is on its way.
    fn start(&mut self, target: Option<&str>, seq: u64) -> bool {
        let is_free = !self.holds(target, seq);
        if is_free {
            self.0.insert(target.map(str::to_owned), Out { seq, is_going: true });
        }
        is_free
    }

    /// Hermes took it, or nobody knows. The state that comes after it says more.
    fn arrived(&mut self, target: Option<&str>) {
        let own = self.0.iter_mut().filter(|(name, _)| name.as_deref() == target);
        own.for_each(|(_, out)| out.is_going = false);
    }

    /// Hermes said how all of it is now, so what isn't on its way any more can be sent again.
    fn looked(&mut self) {
        self.0.retain(|_, out| out.is_going);
    }
}

/// Notices when the user comes back from the browser.
#[derive(Default)]
struct Trip {
    is_begun: bool,
    is_away: bool,
}

impl Trip {
    fn begin(&mut self) {
        self.is_begun = true;
    }

    /// Takes whether the window is in use, and says whether the user came back just now.
    fn is_back(&mut self, is_active: bool) -> bool {
        if !is_active {
            self.is_away = self.is_begun;
        }
        is_active && std::mem::take(&mut self.is_away)
    }
}

impl Connecting {
    /// Hermes said how all of it is now.
    pub(super) fn looked(&mut self) {
        self.sent.looked();
        (self.error, self.is_unsure) = (None, false);
    }
}

/// Whether the user can type values for it now.
fn takes_values(target: &Target) -> bool {
    !target.fields.is_empty() && matches!(target.step(), Step::Approve | Step::TryAgain)
}

impl ChatView {
    fn connection(&self) -> Option<(&RequestId, &Connection)> {
        self.transcript.prompts.iter().find_map(|prompt| Some((&prompt.id, prompt.connection()?)))
    }

    /// Forgets what isn't needed any more, once Hermes says something. What was typed must not stay in memory.
    pub(super) fn follow_connecting(&mut self) {
        let open = self.transcript.prompts.iter().find_map(|prompt| Some((&prompt.id, prompt.connection()?)));
        let Some((id, connection)) = open else {
            self.connecting = Connecting::default();
            return;
        };
        if self.connecting.id.as_ref() != Some(id) {
            self.connecting = Connecting { id: Some(id.clone()), ..Connecting::default() };
        }
        let connecting = &mut self.connecting;
        if connecting.shown.is_none_or(|(seq, _)| seq != connection.seq) {
            connecting.shown = Some((connection.seq, Instant::now()));
        }
        connecting.values.retain(|name, _| connection.target(name).is_some_and(takes_values));
        let is_open = |target: &Target| {
            matches!(target.step(), Step::Open(_)) && connecting.opened.contains(&target.name)
        };
        connecting.trip.is_begun = connection.targets.iter().any(is_open);
    }

    /// Has the right fields for the card.
    pub(super) fn update_connecting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_connecting();
        let Some((_, connection)) = self.connection() else { return };
        let targets = connection.targets.iter().filter(|it| takes_values(it));
        let needed = targets.map(|it| (it.name.clone(), it.fields.clone())).collect::<Vec<_>>();
        for (name, fields) in needed {
            if self.connecting.values.get(&name).is_some_and(|values| values.read(cx).is_for(&fields)) {
                continue;
            }
            let values = cx.new(|cx| Values::new(&fields, window, cx));
            // The button that sends them waits for the last one.
            cx.observe(&values, |_, _, cx| cx.notify()).detach();
            self.connecting.values.insert(name, values);
        }
    }

    /// The user may have connected the app in the browser. So Hermes looks now, and not only at its next turn.
    pub(super) fn back_from_browser(&mut self, window: &Window) {
        if self.connecting.trip.is_back(window.is_window_active())
            && let Some((id, _)) = self.connection()
            && let Some(gateway) = self.gateway.as_ref().filter(|_| self.is_live())
        {
            gateway.tell("connectors.operation.wake", self.connection_params(id));
        }
    }

    fn connection_params(&self, id: &RequestId) -> Value {
        json!({"owner": {"type": "session", "session_id": self.session_id}, "op_id": id, "profile": self.key.profile})
    }

    /// Whether a click was meant for what the card says now. It can change under the pointer.
    fn takes_click(&self, id: &RequestId, seq: u64) -> bool {
        let is_open = self.connection().is_some_and(|(open, it)| open == id && it.seq == seq);
        let is_read = self.connecting.shown.is_some_and(|(shown, at)| shown == seq && at.elapsed() >= LOOK);
        is_open && is_read && self.is_at_rest()
    }

    fn open_link(&mut self, id: &RequestId, seq: u64, name: &str, cx: &mut Context<Self>) {
        let target = self.connection().and_then(|(_, it)| it.target(name));
        let Some(Step::Open(link)) = target.map(Target::step) else { return };
        if self.takes_click(id, seq) && !self.connecting.sent.holds(Some(name), seq) {
            cx.open_url(&link.url);
            self.connecting.opened.insert(name.to_owned());
            self.connecting.trip.begin();
            cx.notify();
        }
    }

    /// Sends what the user says about one target, or that Hermes shall go on.
    fn answer_connection(
        &mut self,
        id: &RequestId,
        seq: u64,
        target: Option<(&str, bool)>,
        cx: &mut Context<Self>,
    ) {
        let Some(gateway) = self.gateway.clone().filter(|_| self.takes_click(id, seq)) else { return };
        let name = target.map(|(name, _)| name.to_owned());
        let result = match target {
            None => go_on(),
            Some((name, false)) => answer(name, Answer::Skip),
            Some((name, true)) => {
                let Some(target) = self.connection().and_then(|(_, it)| it.target(name)) else { return };
                let values = self.connecting.values.get(name).map(|it| it.read(cx));
                let is_ready = if takes_values(target) {
                    values.is_some_and(|it| it.is_complete(cx))
                } else {
                    matches!(target.step(), Step::Approve | Step::TryAgain)
                };
                if !is_ready {
                    return;
                }
                answer(name, Answer::Approve(values.map(|it| it.read(cx)).unwrap_or_default()))
            }
        };
        if !self.connecting.sent.start(name.as_deref(), seq) {
            return;
        }
        // They are on their way, and nothing here needs them again.
        match &name {
            Some(name) => _ = self.connecting.values.remove(name),
            None => self.connecting.values.clear(),
        }
        (self.connecting.error, self.connecting.is_unsure) = (None, false);
        cx.notify();
        let mut params = self.connection_params(id);
        params["result"] = result;
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            let result = gateway.call("connection.respond", params).await;
            this.update(cx, |this, cx| {
                if this.connecting.id.as_ref() != Some(&id) {
                    return;
                }
                this.connecting.sent.arrived(name.as_deref());
                let is_unclear = result.as_ref().is_err_and(|error| !is_refused(error));
                if let Some(error) = result.err().filter(|_| !is_unclear) {
                    this.connecting.error = Some(format!("Hermes didn't take your answer. {error}").into());
                }
                // What Hermes says of its state is newer, or the answer changed nothing, or nobody knows.
                let is_new = this.connection().is_some_and(|(_, it)| it.seq > seq);
                if !is_new {
                    this.look_at_connection(is_unclear, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks Hermes how it is now, also because nobody knows what became of an answer.
    fn look_at_connection(&mut self, is_unclear: bool, cx: &mut Context<Self>) {
        let Some(id) = self.connecting.id.clone() else { return };
        // Without a connection, the next one brings the state with the chat.
        let Some(gateway) = self.gateway.clone() else { return };
        let params = self.connection_params(&id);
        self.connecting.is_unsure = false;
        cx.spawn(async move |this, cx| {
            let state = gateway.call("connectors.operation.status", params).await;
            this.update(cx, |this, cx| {
                if this.connecting.id.as_ref() != Some(&id) {
                    return;
                }
                match state {
                    Ok(state) => {
                        this.connecting.sent.looked();
                        let seq = |this: &Self| this.connection().map(|(_, it)| it.seq);
                        let before = seq(this);
                        this.transcript.follow_connection(&state);
                        if is_unclear && seq(this) == before {
                            this.connecting.error = Some(LOST.into());
                        }
                    }
                    // It is over, and an event says what came of it, unless that got lost.
                    Err(error) if is_refused(&error) => this.transcript.forget_connection(&id),
                    Err(_) => this.connecting.is_unsure = true,
                }
                let changes = this.transcript.show_news();
                this.changed(changes, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn connection_card(
        &self,
        id: &RequestId,
        connection: &Connection,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let seq = connection.seq;
        let needs_user = connection.needs_user();
        let mut has_primary = false;
        let mut content = card_parts();
        for (index, target) in connection.targets.iter().enumerate() {
            if index > 0 {
                content = content.child(div().h(px(1.)).flex_none().bg(theme.border));
            }
            // The first thing to do stands out.
            let is_first =
                !has_primary && matches!(target.step(), Step::Open(_) | Step::Approve | Step::TryAgain);
            has_primary |= is_first;
            content =
                content.child(self.connection_row(id, seq, target, (index, is_first, needs_user), theme, cx));
        }
        if connection.is_suggestion() {
            let names = selectable("suggested", connection.suggested.join(", "));
            let names = (!connection.suggested.is_empty()).then_some(names);
            content = content.children(names).child("You can connect them in the official Hermes app.");
        }
        if connection.misses_targets {
            let note = "Hermes asks for more than this app can show. Here you can only go on without that.";
            content = content.child(div().text_color(theme.warning).child(note));
        }
        let is_held = !self.is_at_rest() || self.connecting.sent.holds(None, seq);
        let key = id.clone();
        let go_on = card_button(SharedString::from(format!("go-on-{id}")), "Continue")
            .map(|it| if connection.is_suggestion() { it.primary() } else { it.outline() })
            .tooltip("Hermes goes on without what is still open here")
            .disabled(is_held)
            .on_click(cx.listener(move |this, _, _, cx| this.answer_connection(&key, seq, None, cx)));
        let until = connection.deadline.and_then(|at| Timestamp::from_second(at as i64).ok());
        let until = until.map(|at| format!("Hermes waits until {}", time_of_day(at, &user_zone())));
        let until = until.map(|text| div().max_w_full().text_xs().text_color(theme.muted).child(text));
        let error = self.connecting.error.clone();
        let error = error.or(self.connecting.is_unsure.then(|| UNSURE.into()));
        let error = error.map(|text| div().text_xs().text_color(theme.error).child(text));
        let look = self.connecting.is_unsure.then(|| {
            let look = card_button(SharedString::from(format!("look-{id}")), "Check again").outline();
            look.on_click(cx.listener(|this, _, _, cx| this.look_at_connection(true, cx)))
        });
        let answers =
            card_parts().children(error).child(card_buttons().child(go_on).children(look).children(until));
        let asking = Asking {
            id: format!("asked-{id}").into(),
            color: theme.highlight,
            title: card_title(title(connection)),
            content: Some(content),
            most: rems(30.),
            answers: Some(answers),
        };
        Some(asking.draw(window, cx))
    }

    fn connection_row(
        &self,
        id: &RequestId,
        seq: u64,
        target: &Target,
        (index, is_first, needs_user): (usize, bool, bool),
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = |name: &str| SharedString::from(format!("{name}-{index}-{id}"));
        let line = |icon: AnyElement, text: SharedString| {
            let text = div().flex_1().min_w_0().child(text);
            div().flex().items_center().gap_2().child(icon_slot().child(icon)).child(text)
        };
        let icon = |name: IconName| Icon::new(name).xsmall();
        let step = target.step();
        let is_opened = self.connecting.opened.contains(&target.name);
        let is_held = !self.is_at_rest() || self.connecting.sent.holds(Some(&target.name), seq);
        let has_failed = matches!(target.state, Some(State::Failed | State::Expired));
        // Where the user can do something, the buttons say so.
        let state = match (&step, target.state) {
            (_, Some(State::Expired)) => Some(
                line(icon(IconName::CircleX).into_any_element(), "The link is too old".into())
                    .text_color(theme.error),
            ),
            (_, Some(State::Failed)) => {
                let text = target.outcome().unwrap_or("Failed").to_owned();
                Some(line(icon(IconName::CircleX).into_any_element(), text.into()).text_color(theme.error))
            }
            (Step::Open(link), _) if is_opened => {
                let text = format!("Waiting until you are done at {} in your browser", link.host);
                Some(line(clock_icon().xsmall().into_any_element(), text.into()).text_color(theme.muted))
            }
            (Step::Open(link), _) => {
                Some(div().text_color(theme.muted).child(format!("Opens {} in your browser", link.host)))
            }
            (Step::Wait, _) => {
                // Nothing turns while the user has to do something else here.
                let sign = match needs_user {
                    true => clock_icon().xsmall().into_any_element(),
                    false => loader(12., theme.accent).into_any_element(),
                };
                Some(line(sign, target.work().into()).text_color(theme.muted))
            }
            (Step::Over, Some(State::Done)) => {
                let text = target.outcome().unwrap_or("Done");
                Some(line(icon(IconName::Check).into_any_element(), text.into()).text_color(theme.success))
            }
            (Step::Over, _) => {
                let text = target.outcome().unwrap_or("Not connected");
                Some(line(icon(IconName::Minus).into_any_element(), text.into()).text_color(theme.muted))
            }
            _ => None,
        };
        let note = match step {
            Step::OnlySkip(why) => Some(div().text_xs().text_color(theme.muted).child(why)),
            _ => None,
        };
        let answer = |button: Button, is_yes: bool, cx: &mut Context<Self>| {
            let (id, name) = (id.clone(), target.name.clone());
            button.on_click(cx.listener(move |this, _, _, cx| {
                this.answer_connection(&id, seq, Some((&name, is_yes)), cx);
            }))
        };
        let first = |button: Button| if is_first { button.primary() } else { button.outline() };
        let does = match &step {
            Step::Open(_) => {
                let label = if is_opened { "Open again" } else { "Connect" };
                let (id, name) = (id.clone(), target.name.clone());
                let button = card_button(key("connect"), label).disabled(is_held);
                let button = if is_opened { button.outline() } else { first(button) };
                Some(button.on_click(cx.listener(move |this, _, _, cx| this.open_link(&id, seq, &name, cx))))
            }
            Step::Approve | Step::TryAgain => {
                let label = if step == Step::Approve { "Approve" } else { "Try again" };
                let values = self.connecting.values.get(&target.name);
                let is_ready = !takes_values(target) || values.is_some_and(|it| it.read(cx).is_complete(cx));
                let button = first(card_button(key("approve"), label)).disabled(is_held || !is_ready);
                Some(answer(button, true, cx))
            }
            _ => None,
        };
        let skip = (!target.is_over)
            .then(|| answer(card_button(key("skip"), "Skip").outline().disabled(is_held), false, cx));
        let buttons =
            (does.is_some() || skip.is_some()).then(|| card_buttons().children(does).children(skip));
        let values = self.connecting.values.get(&target.name).cloned();
        // What it runs is only of interest until that is decided.
        let launch = (!target.launch.is_empty() && !target.is_over)
            .then(|| code(key("launch"), target.launch.clone(), theme, cx));
        let text = |name: &str, text: &str| {
            (!text.is_empty()).then(|| div().child(selectable(key(name), text.to_owned())))
        };
        let detail = text("detail", &target.detail);
        let detail = detail.map(|it| it.text_color(if has_failed { theme.error } else { theme.text }));
        let instructions = text("instructions", &target.instructions).filter(|_| !target.is_over);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(card_title(target.title()))
            .children(effect::rows(&target.facts, theme))
            .children(launch)
            .children(instructions)
            .children(values)
            .children(state)
            .children(detail)
            .children(note)
            .children(buttons)
    }
}

/// What the card is about, in one sentence.
fn title(connection: &Connection) -> String {
    let all = connection.targets.iter().map(|it| it.what).collect::<Vec<_>>();
    let first = all.first().copied().flatten().filter(|first| all.iter().all(|it| *it == Some(*first)));
    let Some((kind, action)) = first else {
        return match all.len() {
            0 if connection.is_suggestion() => "Hermes suggests apps",
            0 | 1 => "Hermes wants to set up something",
            _ => "Hermes wants to set up several things",
        }
        .into();
    };
    let verb = match action {
        Action::SignIn => "sign in to",
        Action::Connect => "connect",
        Action::Install => "install",
        Action::Update => "update",
        Action::Enable => "turn on",
        Action::Disable => "turn off",
        Action::Remove => "remove",
    };
    let (one, several) = match kind {
        Kind::App => ("an app", "apps"),
        Kind::Server => ("an MCP server", "MCP servers"),
        Kind::Plugin => ("a plugin", "plugins"),
        Kind::Skill => ("a skill", "skills"),
    };
    format!("Hermes wants to {verb} {}", if all.len() == 1 { one } else { several })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_clicks_send_one_answer() {
        let mut sent = Sent::default();
        assert!(sent.start(Some("a"), 1));
        assert!(!sent.start(Some("a"), 1), "the second click");
        assert!(sent.start(Some("b"), 1), "the other one waits for its own answer");
        // Another part changed meanwhile, which says nothing about the answer.
        assert!(!sent.start(Some("a"), 2));
        sent.arrived(Some("a"));
        assert!(!sent.holds(Some("a"), 2) && sent.holds(Some("a"), 1) && sent.holds(Some("b"), 2));
        // After the end of the whole question, nothing goes out any more.
        assert!(sent.start(None, 2) && !sent.start(None, 2) && !sent.start(Some("a"), 2));
    }

    #[test]
    fn an_unclear_answer_is_sent_again_only_after_a_look() {
        let mut sent = Sent::default();
        assert!(sent.start(Some("a"), 1));
        sent.looked();
        assert!(!sent.start(Some("a"), 1), "it is still on its way");
        sent.arrived(Some("a"));
        assert!(!sent.start(Some("a"), 1), "nobody knows whether Hermes has it");
        sent.looked();
        assert!(sent.start(Some("a"), 1), "Hermes doesn't have it");
    }

    #[test]
    fn hermes_looks_once_for_each_return() {
        let mut trip = Trip::default();
        assert!(!trip.is_back(false) && !trip.is_back(true), "nothing was opened");
        trip.begin();
        assert!(!trip.is_back(true), "the user is still here");
        for _ in 0..2 {
            assert!(!trip.is_back(false));
            assert!(trip.is_back(true) && !trip.is_back(true));
        }
        trip.is_begun = false;
        assert!(!trip.is_back(false) && !trip.is_back(true), "the app is connected");
    }
}
