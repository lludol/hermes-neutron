//! The card of the failure that a chat stopped at, and the way on from there. Nothing is ever tried again by
//! itself, since each message costs money.

use super::{
    ChatView, card,
    cards::{card_button, card_buttons},
    code,
    guard::{Look, guard},
};
use crate::{
    ago::{now, user_zone},
    failure::{self, Failure, Kind, Reason},
    models::Choice,
    theme::{Theme, clock_icon, icon_slot, selectable, title_tooltip},
};
use gpui::{AnyElement, Context, FontWeight, SharedString, Window, div, prelude::*, rems};
use gpui_kit::component::{Disableable, Icon, IconName, Sizable, button::ButtonVariants};
use jiff::tz::TimeZone;
use std::time::Duration;

/// A reset is looked at this often, in seconds. A timer for all of the time would be late if the computer sleeps.
const LOOK: f64 = 60.;

/// All that is drawn of a failure, so that it is drawn again only if something of it changed.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Card {
    /// The key of its entry.
    pub key: u64,
    kind: Kind,
    title: &'static str,
    line: Option<SharedString>,
    reset: Option<SharedString>,
    /// What to know before trying again.
    notes: Vec<SharedString>,
    /// Some of that says how the next try differs.
    has_changes: bool,
    /// There is a button for it, which works now or not.
    retry: Option<bool>,
    suggestion: Option<(Choice, SharedString)>,
    offers_models: bool,
    billing_url: Option<SharedString>,
    /// The reply ended early, and Hermes can go on from there, now or not.
    can_continue: Option<bool>,
}

/// What a card depends on besides the failure.
struct Around<'a> {
    /// How people call the provider.
    name: Option<SharedString>,
    /// What the next turn will use.
    model: Option<&'a Choice>,
    /// How people call the provider of that.
    source: Option<SharedString>,
    is_ready: bool,
    /// The message is what a routine says, and not one of the user.
    is_instruction: bool,
    /// The message is what Hermes made of a command. The app has only its name, which isn't the same message.
    is_command: bool,
    now: f64,
}

impl Card {
    fn new(key: u64, failure: &Failure, around: Around, zone: &TimeZone) -> Self {
        let Around { name, model, source, is_ready, is_instruction, is_command, now } = around;
        let is_command = is_command && failure.can_retry();
        let is_question = failure.can_retry() && !is_instruction && !is_command;
        let can_continue = (failure.can_go_on() || is_command) && !is_instruction;
        // The message stays, but the next turn is about it too.
        let keeps_news = can_continue && failure.turn.has_news;
        let can_try = is_question || keeps_news || can_continue && is_command;
        let differs = |old: &Option<String>, new: &str| old.as_ref().is_some_and(|old| old != new);
        // Hermes calls all providers that the user added like this, and then doesn't say which one it was.
        let is_unnamed = |provider: &str| provider == "custom";
        let failed_at = failure.provider.clone().filter(|provider| !is_unnamed(provider));
        let other = model.filter(|it| {
            let has_provider = !it.provider.is_empty() && !is_unnamed(&it.provider);
            differs(&failure.model, &it.model) || has_provider && differs(&failed_at, &it.provider)
        });
        let mut notes = Vec::new();
        if let Some(other) = other.filter(|_| can_try) {
            // Two providers can have the same model.
            let is_same = failure.model.as_deref() == Some(&*other.model);
            let source =
                source.filter(|_| is_same).map(|source| format!(" from {source}")).unwrap_or_default();
            let button = if is_question { "Retry" } else { "Continue" };
            notes.push(format!("{button} uses {}{source}.", other.model).into());
        }
        if failure.turn.has_worked && is_question {
            let text =
                "Hermes already used tools for this. Retry starts from your message, and may do it again.";
            notes.push(text.into());
        }
        if failure.turn.has_written && is_question {
            notes.push("Retry drops what Hermes has already written.".into());
        }
        if is_instruction {
            notes.push("This is a run of a routine. To try again, run the routine.".into());
        }
        if failure.turn.is_question && failure.turn.is_unsure && !is_instruction {
            let text =
                "Hermes doesn't say whether this was about your last message, which may have its answer.";
            notes.push(text.into());
        }
        let has_changes = !notes.is_empty();
        if keeps_news && failure.kind != Kind::Other(Reason::Unfinished) {
            let text = "Hermes got news from the background with your message, and would lose it if the message \
                was sent again. Continue keeps both.";
            notes.push(text.into());
        }
        let suggestion = failure.suggestion.as_ref().map(|it| {
            let choice = Choice { provider: it.provider.clone().into(), model: it.model.clone().into() };
            (choice, it.name.clone().into())
        });
        let suggestion = suggestion.filter(|(choice, _)| can_try && model != Some(choice));
        let is_about_model = !matches!(failure.kind, Kind::Other(_));
        Self {
            key,
            kind: failure.kind,
            title: failure.title(),
            line: failure.line(name.as_deref()).map(Into::into),
            reset: failure.resets_at.map(|at| failure::reset(at, now, zone).into()),
            notes,
            has_changes,
            retry: is_question.then_some(is_ready),
            offers_models: can_try && is_about_model && suggestion.is_none(),
            suggestion,
            billing_url: failure.billing_url.clone().map(Into::into),
            can_continue: can_continue.then_some(is_ready),
        }
    }

    /// Paying comes first if that is what is missing.
    fn is_about_money(&self) -> bool {
        matches!(self.kind, Kind::Credits { .. })
            && self.billing_url.is_some()
            && (self.retry.is_none() && self.can_continue.is_none() || !self.has_changes)
    }
}

/// How long the words about a reset stay right, in seconds.
fn until_change(resets_at: f64, now: f64) -> Option<f64> {
    let left = resets_at - now;
    // A little later, or the timer could wake up in the old minute.
    (left > 0.).then(|| if left % LOOK == 0. { LOOK } else { left % LOOK } + 0.05)
}

impl ChatView {
    /// What the list says about a chat whose last turn didn't work.
    pub fn stopped(&self) -> Option<&'static str> {
        let has_failed = self.transcript.has_failed();
        let is_limit = self.transcript.open_failure().is_some_and(|(_, failure)| failure.is_limit());
        has_failed.then_some(if is_limit { "Limit" } else { "Failed" })
    }

    /// Follows all that the card depends on. It runs after each change of the chat, and does nothing if the card
    /// stays the same.
    pub(super) fn update_card(&mut self, cx: &mut Context<Self>) {
        self.update_renewal(cx);
        let open = self.transcript.open_failure();
        let Some((index, failure)) = open.filter(|_| !self.key.is_new()) else {
            self.card_timer = None;
            return self.set_card(None, cx);
        };
        let now = now();
        let known = |provider: &String| self.catalog.as_ref()?.name_of(provider);
        let name = failure.label.clone().map(SharedString::from);
        let name = name.or_else(|| known(failure.provider.as_ref()?));
        let needs_name = name.is_none() && failure.provider.is_some() && self.catalog.is_none();
        let model = &self.model;
        let is_changing = model.wanted.is_some() && !model.is_deferred || model.question.is_some();
        let next = model.wanted.as_ref().or(model.current.as_ref());
        let source = next.map(|it| known(&it.provider.to_string()).unwrap_or_else(|| it.provider.clone()));
        let is_ready = self.can_rewrite(cx) && !is_changing;
        let is_instruction = self.is_instruction() == Some(true);
        let is_command = self.transcript.ends_with_command();
        let around = Around { name, model: next, source, is_ready, is_instruction, is_command, now };
        let key = self.transcript.entries()[index].key;
        let card = Card::new(key, failure, around, &user_zone());
        let change = failure.resets_at.and_then(|at| until_change(at, now));
        self.set_card(Some(card), cx);
        if self.card_timer.is_none()
            && let Some(change) = change
        {
            self.card_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs_f64(change)).await;
                this.update(cx, |this, cx| {
                    this.card_timer = None;
                    this.update_card(cx);
                })
                .ok();
            }));
        }
        if needs_name && self.is_live() && !std::mem::replace(&mut self.has_asked_names, true) {
            self.load_catalog(cx);
        }
    }

    fn set_card(&mut self, card: Option<Card>, cx: &mut Context<Self>) {
        if self.card == card {
            return;
        }
        let old = std::mem::replace(&mut self.card, card);
        // The time until a reset is no reason to read it again.
        let asks = |card: &Option<Card>| card.clone().map(|card| Card { reset: None, ..card });
        self.card_changes += usize::from(asks(&old) != asks(&self.card));
        let keys = [&old, &self.card].map(|card| card.as_ref().map(|card| card.key));
        self.remeasure(keys, cx);
    }

    /// These entries have another height now.
    pub(super) fn remeasure(&self, keys: [Option<u64>; 2], cx: &mut Context<Self>) {
        self.remeasure_all(&keys.into_iter().flatten().collect::<Vec<_>>(), cx);
    }

    pub(super) fn remeasure_all(&self, keys: &[u64], cx: &mut Context<Self>) {
        let entries = self.transcript.entries().iter().enumerate();
        let places = entries.filter(|(_, entry)| keys.contains(&entry.key)).map(|(index, _)| index);
        let places =
            places.flat_map(|index| [Some(index), self.below(index, cx)]).flatten().collect::<Vec<_>>();
        self.scroller.update(cx, |scroller, cx| {
            for index in places {
                scroller.remeasure_items(index..index + 1, cx);
            }
        });
        self.redraw(cx);
    }

    /// Looks at the card for the messages, which are cached. It has to do so whenever the chat is drawn.
    pub(super) fn follow_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.card.as_ref().map(|card| format!("failed-{}-{}", card.key, self.card_changes));
        self.card_look = id.map(|id| Look::follow(id.into(), window, cx));
    }

    /// The card if the chat stopped at this failure, or else one line about it.
    pub(super) fn failed(
        &self,
        index: usize,
        key: u64,
        failure: &Failure,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(shown) = self.card.as_ref().filter(|card| card.key == key) else {
            let name = failure.label.as_ref().map(|name| format!(" · {name}")).unwrap_or_default();
            let line = div().id(("failure", key)).min_w_0().truncate().text_xs().text_color(theme.muted);
            let line = line.tooltip(title_tooltip(failure.text.clone().into()));
            let line = line.child(format!("{}{name}", failure.title()));
            return div().flex().justify_center().child(line).into_any_element();
        };
        let is_limit = !matches!(shown.kind, Kind::Other(_));
        let (color, icon) = match is_limit {
            true => (theme.highlight, Icon::new(IconName::TriangleAlert).small().text_color(theme.warning)),
            false => (theme.error, Icon::new(IconName::CircleX).small().text_color(theme.error)),
        };
        let title = div().min_w_0().font_weight(FontWeight::SEMIBOLD).child(shown.title);
        let title = div().flex().items_center().gap_2().child(icon_slot().child(icon)).child(title);
        let is_open = self.expanded.contains(&key);
        // Without a sentence, the error itself is all there is to say.
        let has_details = shown.line.is_some();
        let text = match &shown.line {
            Some(line) => selectable(("failure", key), line.clone()),
            None => selectable(("failure", key), failure.text.clone()),
        };
        let notes =
            shown.notes.iter().map(|note| div().text_xs().text_color(theme.muted).child(note.clone()));
        let details = (has_details && is_open)
            .then(|| code(("failure-text", key), failure.text.clone(), theme, cx).max_h(rems(20.)));
        let reset = shown.reset.clone().map(|reset| {
            let clock = icon_slot().child(clock_icon().xsmall());
            let line = div().flex().items_center().gap_2().min_w_0().text_xs().text_color(theme.muted);
            line.child(clock).child(div().min_w_0().child(reset))
        });
        let details_button = has_details.then(|| {
            card_button("failure-details", if is_open { "Hide details" } else { "Details" }).ghost().on_click(
                cx.listener(move |this, _, _, cx| {
                    this.toggle(index, key, cx);
                    this.redraw(cx);
                }),
            )
        });
        let is_about_money = shown.is_about_money();
        let billing = shown.billing_url.clone().map(|url| {
            let button = card_button("billing", "Open billing page").tooltip(url.clone());
            let button = if is_about_money { button.primary() } else { button.outline() };
            button.on_click(move |_, _, cx| cx.open_url(&url))
        });
        let is_ready = shown.retry.or(shown.can_continue) == Some(true);
        let model =
            match &shown.suggestion {
                Some((choice, name)) => {
                    let choice = choice.clone();
                    let button = card_button("suggested-model", format!("Use {name}"));
                    Some(button.on_click(
                        cx.listener(move |this, _, _, cx| this.set_model(choice.clone(), None, cx)),
                    ))
                }
                None if shown.offers_models => {
                    let button = card_button("other-model", "Use another model");
                    Some(button.on_click(cx.listener(|this, _, window, cx| {
                        if this.picker.is_none() {
                            this.open_picker(window, cx);
                        }
                        cx.notify();
                    })))
                }
                None => None,
            };
        let is_closed = self.is_closed();
        let model = model.filter(|_| !is_closed).map(|button| button.outline().disabled(!is_ready));
        let retry = shown.retry.filter(|_| !is_closed).map(|is_ready| {
            let button = card_button("retry-turn", "Retry").disabled(!is_ready);
            let button = if is_about_money { button.outline() } else { button.primary() };
            button.on_click(cx.listener(|this, _, window, cx| this.retry_failed(window, cx)))
        });
        let go_on = shown.can_continue.filter(|_| !is_closed).map(|is_ready| {
            let button = card_button("continue", "Continue").disabled(!is_ready);
            let button = if is_about_money { button.outline() } else { button.primary() };
            button.on_click(cx.listener(|this, _, window, cx| this.go_on(window, cx)))
        });
        let buttons = card_buttons().flex_auto().max_w_full().justify_end().children(details_button);
        let buttons = buttons
            .children(self.renew_button(key))
            .children(model)
            .children(billing)
            .children(retry)
            .children(go_on);
        let card = card(color)
            .flex()
            .flex_col()
            .gap_3()
            .child(title)
            .child(text)
            .children(details)
            .children(notes)
            .children(self.renew_note(key, theme, cx))
            .child(div().flex().flex_wrap().items_center().gap_2().children(reset).child(buttons));
        match &self.card_look {
            Some(look) => guard(card, look).into_any_element(),
            None => card.into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::failure::Turn;
    use serde_json::json;

    const NOW: f64 = 1_800_000_000.;

    fn failure(code: &str, billing: serde_json::Value) -> Failure {
        let surface = json!({"layer": "provider", "code": code, "retryable": true, "provider": "anthropic",
            "model": "a", "resets_at": NOW + 3840., "usage_limit": {"suggestions": [
            {"provider": "anthropic", "model": "b", "label": "Model B"}]}});
        let value = json!({"error_surface": surface, "billing": billing});
        let failure = Failure::parse(&value, "HTTP 429".into(), NOW).unwrap();
        failure.of(Turn { row: Some(4), is_question: true, ..Turn::default() })
    }

    fn choice(model: &'static str) -> Choice {
        Choice { provider: "anthropic".into(), model: model.into() }
    }

    fn draw_in(is_instruction: bool, failure: &Failure, model: &Choice, now: f64) -> Card {
        let source = Some("Anthropic".into());
        let around = Around {
            name: None,
            model: Some(model),
            source,
            is_ready: true,
            is_instruction,
            is_command: false,
            now,
        };
        Card::new(1, failure, around, &TimeZone::UTC)
    }

    fn draw(failure: &Failure, model: &Choice, now: f64) -> Card {
        draw_in(false, failure, model, now)
    }

    #[test]
    fn the_picked_model_is_the_one_that_is_tried() {
        let failure = failure("rate_limit", json!(null));
        let before = draw(&failure, &choice("a"), NOW);
        assert_eq!(before.suggestion, Some((choice("b"), "Model B".into())));
        assert!(before.notes.is_empty() && !before.offers_models && before.retry == Some(true));
        let after = draw(&failure, &choice("b"), NOW);
        assert_eq!(after.notes, ["Retry uses b."]);
        assert!(after.suggestion.is_none() && after.offers_models);
        let elsewhere = Choice { provider: "other".into(), model: "a".into() };
        assert_eq!(draw(&failure, &elsewhere, NOW).notes, ["Retry uses a from Anthropic."]);
        // Hermes leaves out the name of a provider that the user added.
        let own = |provider: &str| Choice { provider: provider.to_owned().into(), model: "a".into() };
        let failed = |provider: &str| {
            let mut failure = failure.clone();
            failure.provider = Some(provider.into());
            failure
        };
        assert!(draw(&failed("custom"), &own("custom:lab"), NOW).notes.is_empty());
        assert!(draw(&failed("custom:lab"), &own("custom"), NOW).notes.is_empty());
        assert_eq!(draw(&failed("custom:lab"), &own("custom:home"), NOW).notes.len(), 1);
    }

    #[test]
    fn only_a_message_of_the_user_can_be_tried_again() {
        let mut failure = failure("rate_limit", json!(null));
        failure.turn = Turn { has_worked: true, ..Turn::default() };
        let card = draw(&failure, &choice("b"), NOW);
        assert_eq!((card.retry, card.suggestion, card.offers_models), (None, None, false));
        assert!(card.notes.is_empty());
    }

    #[test]
    fn a_run_of_a_routine_is_not_tried_again_here() {
        let mut limit = failure("rate_limit", json!(null));
        limit.turn.has_worked = true;
        let card = draw_in(true, &limit, &choice("b"), NOW);
        assert_eq!((card.retry, card.suggestion, card.offers_models), (None, None, false));
        assert_eq!(card.notes, ["This is a run of a routine. To try again, run the routine."]);
        assert!(card.reset.is_some());
        let cut_off = draw_in(true, &failure("truncated", json!(null)), &choice("a"), NOW);
        assert_eq!(cut_off.can_continue, None);
    }

    #[test]
    fn says_that_tools_may_run_again() {
        let mut failure = failure("overloaded", json!(null));
        failure.turn.has_worked = true;
        let card = draw(&failure, &choice("a"), NOW);
        assert!(card.notes.len() == 1 && card.kind == Kind::Other(Reason::Overloaded) && !card.offers_models);
    }

    #[test]
    fn says_that_a_begun_reply_is_dropped() {
        let mut failure = failure("stream_drop", json!(null));
        failure.turn.has_written = true;
        assert_eq!(draw(&failure, &choice("a"), NOW).notes, ["Retry drops what Hermes has already written."]);
    }

    #[test]
    fn offers_nothing_if_there_may_be_an_answer() {
        let mut failure = failure("overloaded", json!(null));
        failure.turn.is_unsure = true;
        let card = draw(&failure, &choice("b"), NOW);
        assert!(card.retry.is_none() && card.suggestion.is_none() && card.notes.len() == 1);
    }

    #[test]
    fn a_reply_that_was_cut_off_can_go_on() {
        let mut failure = failure("truncated", json!(null));
        failure.turn.has_written = true;
        let card = draw(&failure, &choice("a"), NOW);
        assert!(card.retry.is_none() && card.notes.is_empty() && card.can_continue == Some(true));
        // The same after some work, which would only be done again.
        (failure.turn.has_written, failure.turn.has_worked) = (false, true);
        let card = draw(&failure, &choice("a"), NOW);
        assert!(card.retry.is_none() && card.can_continue == Some(true));
        // There is nothing to go on from.
        failure.turn.has_worked = false;
        let card = draw(&failure, &choice("a"), NOW);
        assert!(card.retry == Some(true) && card.can_continue.is_none());
        failure.turn.is_question = false;
        let card = draw(&failure, &choice("a"), NOW);
        assert!(card.retry.is_none() && card.can_continue.is_none());
        assert!(!draw(&self::failure("rate_limit", json!(null)), &choice("a"), NOW).can_continue.is_some());
    }

    #[test]
    fn a_message_with_news_goes_on_without_a_retry() {
        let mut failure = failure("rate_limit", json!(null));
        (failure.turn.is_question, failure.turn.has_news) = (false, true);
        let card = draw(&failure, &choice("a"), NOW);
        assert_eq!((card.retry, card.can_continue, card.notes.len()), (None, Some(true), 1));
        assert!(card.suggestion.is_some());
        assert_eq!(draw(&failure, &choice("b"), NOW).notes[0], "Continue uses b.");
        failure.turn.is_unsure = true;
        let card = draw(&failure, &choice("a"), NOW);
        assert!(card.retry.is_none() && card.can_continue.is_none() && card.suggestion.is_none());
        let mut unpaid = self::failure("billing", json!({"billing_url": "https://example.com/"}));
        (unpaid.turn.is_question, unpaid.turn.has_news) = (false, true);
        assert!(draw(&unpaid, &choice("a"), NOW).is_about_money());
        assert!(!draw(&unpaid, &choice("b"), NOW).is_about_money());
    }

    #[test]
    fn a_command_goes_on_without_a_retry() {
        let draw = |failure: &Failure, model: &Choice| {
            let source = Some("Anthropic".into());
            let around = Around {
                name: None,
                model: Some(model),
                source,
                is_ready: true,
                is_instruction: false,
                is_command: true,
                now: NOW,
            };
            Card::new(1, failure, around, &TimeZone::UTC)
        };
        let mut failure = failure("rate_limit", json!(null));
        failure.turn.has_worked = true;
        let card = draw(&failure, &choice("b"));
        assert_eq!((card.retry, card.can_continue), (None, Some(true)));
        assert_eq!(card.notes, ["Continue uses b."]);
        failure.turn.is_question = false;
        let card = draw(&failure, &choice("b"));
        assert_eq!((card.retry, card.can_continue, card.offers_models), (None, None, false));
    }

    #[test]
    fn paying_comes_first_until_there_is_another_model() {
        let failure = failure("billing", json!({"billing_url": "https://example.com/"}));
        assert!(draw(&failure, &choice("a"), NOW).is_about_money());
        assert!(!draw(&failure, &choice("b"), NOW).is_about_money());
    }

    #[test]
    fn the_card_changes_once_a_minute() {
        let failure = failure("rate_limit", json!(null));
        let card = |after: f64| draw(&failure, &choice("a"), NOW + after);
        assert_eq!(card(0.).reset.unwrap(), "Resets in 1h 04m");
        assert_eq!(card(1.), card(59.));
        assert_eq!(card(3841.).reset.unwrap(), "The limit should be over");
        assert_eq!(until_change(NOW + 90., NOW).map(f64::round), Some(30.));
        assert_eq!(until_change(NOW + 120., NOW).map(f64::round), Some(60.));
        assert_eq!(until_change(NOW, NOW), None);
    }
}
