//! How full the context of a chat is, what fills it, and what came of compressing it.
//!
//! Hermes says it after each call of a model. Without a running agent it often knows only what a chat has used in all,
//! which says nothing about the context. Then there is no number, and never a 0.

use crate::{gateway::Refusal, limits, models::Choice, theme::Theme, transcript::Event, usage::words::short};
use gpui::{Hsla, SharedString};
use serde_json::Value;

/// How many parts the popup lists. The rest is one more.
const MOST_PARTS: usize = 6;

/// How much of the context is used.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fill {
    pub used: u64,
    pub max: u64,
    /// Hermes counted it itself, and not the provider.
    pub is_estimate: bool,
}

impl Fill {
    /// Hermes leaves these out if it doesn't know them, or says 0 for the largest number.
    fn parse(value: &Value) -> Option<Self> {
        let number = |name: &str| value[name].as_u64().filter(|it| *it > 0);
        let is_estimate = value["context_estimated"].as_bool().unwrap_or(false);
        Some(Self { used: number("context_used")?, max: number("context_max")?, is_estimate })
    }

    /// The same after Hermes compressed a chat in the background, with names of its own.
    fn parse_compacted(value: &Value) -> Option<Self> {
        let number = |name: &str| value[name].as_u64().filter(|it| *it > 0);
        let is_estimate = value["context_source"] != "provider_usage";
        Some(Self { used: number("context_tokens")?, max: number("context_length")?, is_estimate })
    }

    pub fn share(&self) -> f64 {
        (self.used as f64 / self.max as f64).min(1.)
    }

    pub fn percent(&self) -> u8 {
        (self.share() * 100.).round() as u8
    }

    /// A little is not nothing.
    pub fn percent_text(&self) -> SharedString {
        match self.percent() {
            0 => "<1%".into(),
            percent => format!("{percent}%").into(),
        }
    }

    pub fn color(&self, theme: Theme) -> Option<Hsla> {
        limits::color(self.percent(), theme)
    }

    /// Such as “About 84K of 200K tokens”.
    pub fn text(&self) -> String {
        let about = if self.is_estimate { "About " } else { "" };
        format!("{about}{} of {} tokens", short(self.used), short(self.max))
    }
}

/// What is known about the context of one chat.
#[derive(Default)]
pub struct Gauge {
    /// With the model that it was read for, since another one can hold more or less.
    fill: Option<(Fill, Option<Choice>)>,
    compressions: u64,
    /// The model that this was about last, so that another choice is seen.
    model: Option<Choice>,
    /// There is a reason to ask for the number, which wasn't looked at yet.
    is_due: bool,
    /// How often the number became another one, or wrong.
    changes: u64,
}

/// What Hermes was asked about. The number in its answer counts only while all of this is still so.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    chat: String,
    model: Option<Choice>,
    changes: u64,
}

impl Gauge {
    /// Takes the state of a chat that was just opened, which says all that Hermes knows.
    pub fn open(&mut self, snapshot: &Value, model: Option<&Choice>) {
        let usage = &snapshot["info"]["usage"];
        self.fill = Fill::parse(usage).map(|fill| (fill, model.cloned()));
        self.compressions = usage["compressions"].as_u64().unwrap_or(0);
        self.model = model.cloned();
        self.is_due = true;
        self.changes += 1;
    }

    /// Follows a live event. `model` is the one that the chat has after it.
    pub fn follow(&mut self, event: &Event, model: Option<&Choice>) {
        let payload = &event.payload;
        if has_compressed(event) {
            // The number is from before, and so is an answer that is on its way.
            self.fill = None;
            self.is_due = true;
            self.changes += 1;
        }
        if !matches!(event.kind.as_str(), "session.usage" | "message.complete") {
            return;
        }
        let usage = &payload["usage"];
        if let Some(count) = usage["compressions"].as_u64().or(payload["compression_count"].as_u64()) {
            self.compressions = count;
        }
        let is_rewritten = payload["prompt_cache_warm_until"].as_f64() == Some(0.);
        if let Some(fill) = Fill::parse(usage).or_else(|| Fill::parse_compacted(payload)) {
            self.fill = Some((fill, model.cloned()));
            self.changes += 1;
        } else if !usage["compressions"].is_null() || usage.is_null() && is_rewritten {
            // It would have said how full the context is, or the chat was changed so that the last number is wrong.
            // For another model, there was no number that could become wrong.
            self.changes += u64::from(self.fill(model).is_some());
            self.fill = None;
        }
    }

    /// Whether to ask for the number now. Call it only while the chat is shown and rests. It says yes once for each
    /// reason, and only if nothing is known: the chat was read, it was compressed, or it has another model.
    pub fn is_wanted(&mut self, model: Option<&Choice>) -> bool {
        if self.model.as_ref() != model {
            self.model = model.cloned();
            self.is_due = true;
        }
        std::mem::take(&mut self.is_due) && self.fill(model).is_none()
    }

    /// What a question would be about now.
    pub fn about(&self, chat: &str, model: Option<&Choice>) -> Asked {
        Asked { chat: chat.to_owned(), model: model.cloned(), changes: self.changes }
    }

    /// Takes note that Hermes is asked now, whatever the reason was.
    pub fn ask(&mut self, chat: &str, model: Option<&Choice>) -> Asked {
        self.model = model.cloned();
        self.is_due = false;
        self.about(chat, model)
    }

    /// Takes the answer, and says whether it gave a new number. It gives none if a newer one came meanwhile, or if
    /// the chat or its model is another one by now.
    pub fn read(&mut self, breakdown: &Value, asked: &Asked, chat: &str, model: Option<&Choice>) -> bool {
        let fill = Fill::parse(breakdown).filter(|_| *asked == self.about(chat, model));
        let Some(fill) = fill else { return false };
        self.fill = Some((fill, model.cloned()));
        self.changes += 1;
        true
    }

    /// The number, unless it isn't known for the model that the chat has now.
    pub fn fill(&self, model: Option<&Choice>) -> Option<Fill> {
        self.fill.as_ref().filter(|(_, of)| of.as_ref() == model).map(|(fill, _)| *fill)
    }

    /// How often Hermes compressed the chat, if it ever did.
    pub fn compressed(&self) -> Option<String> {
        match self.compressions {
            0 => None,
            1 => Some("compressed once".into()),
            2 => Some("compressed twice".into()),
            count => Some(format!("compressed {count} times")),
        }
    }
}

/// Something that fills the context, such as the conversation or the tools.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub name: SharedString,
    pub tokens: u64,
}

/// What fills the context, the largest first.
pub fn parts(answer: &Value) -> Vec<Part> {
    let part = |it: &Value| {
        let name = it["label"].as_str().or(it["id"].as_str())?.trim();
        let tokens = it["tokens"].as_u64().filter(|it| *it > 0)?;
        (!name.is_empty()).then(|| Part { name: name.to_owned().into(), tokens })
    };
    let mut parts: Vec<_> = answer["categories"].as_array().into_iter().flatten().filter_map(part).collect();
    parts.sort_by_key(|part| std::cmp::Reverse(part.tokens));
    if parts.len() > MOST_PARTS {
        let tokens = parts.drain(MOST_PARTS - 1..).map(|part| part.tokens).sum();
        parts.push(Part { name: "Other".into(), tokens });
    }
    parts
}

/// What a chat does now, as far as it matters for compressing it.
#[derive(Clone, Copy, Default)]
pub struct Now {
    pub is_offline: bool,
    pub is_compressing: bool,
    /// It is being read, or couldn't be.
    pub is_unread: bool,
    pub is_empty: bool,
    /// Hermes waits for an answer.
    pub asks: bool,
    pub is_working: bool,
    /// Nobody knows what became of the last turn.
    pub is_lost: bool,
    pub has_queue: bool,
    pub is_sending: bool,
    pub is_changing_model: bool,
}

impl Now {
    /// Whether the chat rests, so that the number of its context can be asked for. A turn says it at its end.
    pub fn can_ask_fill(self) -> bool {
        let holds = [
            self.is_offline,
            self.is_compressing,
            self.is_unread,
            self.is_empty,
            self.asks,
            self.is_working,
            self.is_sending,
            self.is_changing_model,
        ];
        !holds.contains(&true)
    }

    /// Why the chat can't be compressed.
    pub fn why_not(self) -> Option<&'static str> {
        let reasons = [
            (self.is_offline, "There is no connection to Hermes."),
            (self.is_compressing, "This can take some minutes."),
            (self.is_unread, "The chat isn't read yet."),
            (self.is_empty, "There is nothing to compress yet."),
            (self.asks, "Hermes waits for your answer."),
            (self.is_working, "Hermes still works."),
            (self.is_lost, "First decide about the last message."),
            (self.is_sending, "A message is being sent."),
            (self.has_queue, "A message still waits."),
            (self.is_changing_model, "The model is being changed."),
        ];
        reasons.into_iter().find(|(holds, _)| *holds).map(|(_, reason)| reason)
    }
}

/// What came of it.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// A quiet line in the chat.
    Done(String),
    /// It didn't work, and the chat is as it was.
    Failed(String),
    /// Nobody knows.
    Unknown,
}

/// The numbers after a `~`, such as those in “Approx request size: ~180,000 → ~40,000 tokens”. Hermes says them nowhere
/// else.
fn estimates(line: &str) -> Vec<u64> {
    let number = |text: &str| {
        let digits: String =
            text.chars().take_while(|it| it.is_ascii_digit() || *it == ',').filter(|it| *it != ',').collect();
        digits.parse().ok()
    };
    line.split('~').skip(1).filter_map(number).collect()
}

impl Outcome {
    /// Reads the answer to `compress`.
    pub fn parse(answer: &Value) -> Self {
        let summary = &answer["summary"];
        let is = |name: &str| summary[name] == true;
        if is("blocked_by_data_policy") {
            return Self::Failed("Not compressed. Your data policy allows no model for the summary.".into());
        }
        if is("aborted") || answer["status"] == "aborted" {
            // The note goes on with what the provider said.
            let reason = summary["note"].as_str().and_then(|note| note.split_once("Reason: "));
            let reason =
                reason.map(|(_, reason)| format!(" The reason: {}", reason.trim())).unwrap_or_default();
            return Self::Failed(format!("Not compressed. Hermes couldn't write the summary.{reason}"));
        }
        if is("refused_would_grow") {
            return Self::Done("Not compressed: the summary would be longer than the messages".into());
        }
        if is("noop") || answer["status"] == "noop" {
            return Self::Done("Nothing to compress: Hermes keeps the newest messages as they are".into());
        }
        let mut text = "Compressed".to_owned();
        if let [before, after] = estimates(summary["token_line"].as_str().unwrap_or_default())[..] {
            text = format!("{text}: {} to {} tokens", short(before), short(after));
        }
        if is("fallback_used") {
            text.push_str(", but the summary is only a short one");
        }
        Self::Done(text)
    }

    /// Reads why Hermes didn't do it.
    pub fn refused(refusal: &Refusal) -> Self {
        if !refusal.is_sure() {
            return Self::Unknown;
        }
        let reason = match refusal.message.as_str() {
            _ if is_compressing(refusal) => "Hermes compresses this chat already.",
            "session_busy" | "unknown_execution" => "Hermes is busy with this chat. Try again later.",
            "revision_conflict" | "stale_generation" => "The chat was changed meanwhile. Try again.",
            "compression_checkpoint_required" | "runtime_coordination_required" => {
                "The settings of Hermes don't allow it for this chat."
            }
            "permission_denied" => "You may not change this chat.",
            "runtime_draining" | "runtime_retired" => "Hermes is starting again. Try again later.",
            _ if refusal.is_unknown_method() || refusal.message == "invalid_params" => {
                "This Hermes can't do it."
            }
            other => {
                let detail = refusal.data["detail"].as_str().unwrap_or(other);
                return Self::Failed(format!("Not compressed. {detail}"));
            }
        };
        Self::Failed(format!("Not compressed. {reason}"))
    }
}

/// Whether the chat is being compressed already, by this app or another one.
pub fn is_compressing(refusal: &Refusal) -> bool {
    refusal.message == "session_busy" && refusal.data["field"] == "compression"
}

/// Whether an event says that the chat was compressed, by whomever.
pub fn has_compressed(event: &Event) -> bool {
    let payload = &event.payload;
    event.kind == "session.updated"
        && payload["operation"] == "compress"
        && payload["status"] != "noop"
        && payload["status"] != "preview"
        && !payload["target_session_id"].is_null()
}

/// The newest summary among the stored rows of a chat. If there is a newer one later, the chat was compressed.
pub fn last_summary(rows: &[Value]) -> Option<i64> {
    let summaries = rows.iter().filter(|row| row["row_kind"] == "compaction");
    summaries.filter_map(|row| row["row_id"].as_i64()).max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model(name: &str) -> Choice {
        Choice::parse(&json!({"model": name, "provider": "anthropic"})).unwrap()
    }

    fn usage(used: u64, max: u64) -> Value {
        json!({"calls": 3, "compressions": 0, "context_used": used, "context_max": max, "context_estimated": false})
    }

    fn event(kind: &str, payload: Value) -> Event {
        Event { kind: kind.into(), payload, ..Event::default() }
    }

    #[test]
    fn says_how_full_the_context_is() {
        let fill = |used, max, is_estimate| Fill { used, max, is_estimate };
        assert_eq!(fill(84_000, 200_000, false).text(), "84K of 200K tokens");
        assert_eq!(fill(84_000, 1_000_000, true).text(), "About 84K of 1M tokens");
        let percent = |used, max| fill(used, max, false).percent_text();
        assert_eq!([percent(84_000, 200_000), percent(900, 200_000), percent(9, 3)], ["42%", "<1%", "100%"]);
    }

    #[test]
    fn what_is_unknown_is_missing_and_not_zero() {
        let one = model("one");
        for info in [
            json!({}),
            json!({"usage": null}),
            // Without an agent, Hermes knows only what the chat used in all.
            json!({"usage": {"calls": 9, "total": 50_000}}),
            json!({"usage": usage(0, 200_000)}),
            json!({"usage": usage(84_000, 0)}),
            json!({"usage": {"context_percent": 42}}),
        ] {
            let mut gauge = Gauge::default();
            gauge.open(&json!({"info": info}), Some(&one));
            assert_eq!(gauge.fill(Some(&one)), None, "{info}");
            assert_eq!(gauge.compressed(), None);
        }
    }

    #[test]
    fn follows_a_turn() {
        let one = model("one");
        let mut gauge = Gauge::default();
        let mut used = |kind: &str, payload: Value| {
            gauge.follow(&event(kind, payload), Some(&one));
            gauge.fill(Some(&one)).map(|fill| fill.used)
        };
        assert_eq!(used("session.usage", json!({"usage": usage(10_000, 200_000)})), Some(10_000));
        assert_eq!(used("message.complete", json!({"usage": usage(12_000, 200_000)})), Some(12_000));
        // These say nothing about it.
        assert_eq!(used("message.complete", json!({"status": "error"})), Some(12_000));
        assert_eq!(used("session.usage", json!({"usage": {"active_subagents": 1}})), Some(12_000));
        assert_eq!(used("session.info", json!({"running": true})), Some(12_000));
        // Here it would be if Hermes knew it.
        assert_eq!(used("session.usage", json!({"usage": {"calls": 3, "compressions": 1}})), None);
        assert_eq!(used("session.usage", json!({"usage": usage(13_000, 200_000)})), Some(13_000));
        // The chat got another start, such as after it was compressed.
        assert_eq!(used("session.usage", json!({"prompt_cache_warm_until": 0.0})), None);
        let compacted = json!({"prompt_cache_warm_until": 0.0, "compression_count": 2, "context_tokens": 9000,
            "context_length": 200_000, "context_source": "local_estimate"});
        assert_eq!(used("session.usage", compacted), Some(9000));
        assert_eq!(gauge.compressed().as_deref(), Some("compressed twice"));
        assert!(gauge.fill(Some(&one)).unwrap().is_estimate);
    }

    #[test]
    fn a_number_is_for_one_model_only() {
        let (one, two) = (model("one"), model("two"));
        let mut gauge = Gauge::default();
        gauge.open(&json!({"info": {"usage": usage(84_000, 200_000)}}), Some(&one));
        assert_eq!(gauge.fill(Some(&two)), None);
        gauge.follow(&event("session.usage", json!({"usage": usage(85_000, 1_000_000)})), Some(&two));
        assert_eq!(gauge.fill(Some(&two)).unwrap().max, 1_000_000);
    }

    fn breakdown(used: u64) -> Value {
        json!({"context_used": used, "context_max": 200_000, "context_estimated": true})
    }

    fn opened(model: &Choice, info: Value) -> Gauge {
        let mut gauge = Gauge::default();
        gauge.open(&json!({"info": info}), Some(model));
        gauge
    }

    #[test]
    fn asks_once_for_each_reason_and_only_if_nothing_is_known() {
        let (one, two) = (model("one"), model("two"));
        let (first, second) = (Some(&one), Some(&two));
        // It was read, and whatever comes of the question, that was it.
        let mut gauge = opened(&one, json!({}));
        assert!(gauge.is_wanted(first));
        assert!(!gauge.is_wanted(first));
        // Another model, also the one before it.
        assert!(gauge.is_wanted(second) && !gauge.is_wanted(second));
        assert!(gauge.is_wanted(first) && !gauge.is_wanted(first));
        // Compressed, also by another app, and the event that follows is no second reason.
        let done = json!({"operation": "compress", "target_session_id": "a"});
        gauge.follow(&event("session.updated", done), first);
        assert!(gauge.is_wanted(first));
        gauge.follow(&event("session.usage", json!({"prompt_cache_warm_until": 0.0})), first);
        assert!(!gauge.is_wanted(first));
        // Read again.
        gauge.open(&json!({"info": {}}), first);
        assert!(gauge.is_wanted(first));
        // A known number needs no question, and losing it later is none of the reasons.
        let mut gauge = opened(&one, json!({"usage": usage(84_000, 200_000)}));
        assert!(!gauge.is_wanted(first));
        gauge.follow(&event("session.usage", json!({"prompt_cache_warm_until": 0.0})), first);
        assert!(!gauge.is_wanted(first));
        // Another model can hold more or less.
        assert!(gauge.is_wanted(second));
        // A turn of the new model said it before the chat rested.
        let mut gauge = opened(&one, json!({}));
        gauge.follow(&event("message.complete", json!({"usage": usage(9000, 200_000)})), second);
        assert!(!gauge.is_wanted(second));
        // The popup asked already.
        let mut gauge = opened(&one, json!({}));
        gauge.ask("a", first);
        assert!(!gauge.is_wanted(first));
    }

    #[test]
    fn an_answer_counts_only_while_nothing_has_changed() {
        let (one, two) = (model("one"), model("two"));
        let (first, second) = (Some(&one), Some(&two));
        let used = |gauge: &Gauge, model| gauge.fill(model).map(|fill| fill.used);
        let mut gauge = opened(&one, json!({}));
        let asked = gauge.ask("a", first);
        // Without numbers, it changes nothing.
        assert!(!gauge.read(&json!({"context_used": 0, "context_max": 0}), &asked, "a", first));
        // Another chat, and another model.
        assert!(!gauge.read(&breakdown(7), &asked, "b", first));
        assert!(!gauge.read(&breakdown(7), &asked, "a", second));
        assert_eq!(used(&gauge, first), None);
        assert!(gauge.read(&breakdown(7), &asked, "a", first));
        assert_eq!(used(&gauge, first), Some(7));
        // A turn said a newer one.
        let asked = gauge.ask("a", first);
        gauge.follow(&event("message.complete", json!({"usage": usage(9000, 200_000)})), first);
        assert!(!gauge.read(&breakdown(7), &asked, "a", first));
        assert_eq!(used(&gauge, first), Some(9000));
        // The chat was compressed, or read again.
        let done = json!({"operation": "compress", "target_session_id": "a"});
        let asked = gauge.ask("a", first);
        gauge.follow(&event("session.updated", done), first);
        assert!(!gauge.read(&breakdown(7), &asked, "a", first));
        let asked = gauge.ask("a", first);
        gauge.open(&json!({"info": {}}), first);
        assert!(!gauge.read(&breakdown(7), &asked, "a", first));
        assert_eq!(used(&gauge, first), None);
        // That another model has no number left is no news about this one.
        let mut gauge = opened(&one, json!({"usage": usage(84_000, 200_000)}));
        let asked = gauge.ask("a", second);
        gauge.follow(&event("session.usage", json!({"prompt_cache_warm_until": 0.0})), second);
        assert!(gauge.read(&breakdown(7), &asked, "a", second));
    }

    #[test]
    fn lists_the_largest_parts_first_and_loses_none() {
        let category =
            |label: &str, tokens: u64| json!({"id": label, "label": label, "tokens": tokens, "color": "red"});
        let few =
            json!({"categories": [category("Rules", 5), category("Skills", 0), category("Conversation", 9)]});
        let read: Vec<_> = parts(&few).into_iter().map(|it| (it.name.to_string(), it.tokens)).collect();
        assert_eq!(read, [("Conversation".into(), 9), ("Rules".into(), 5)]);
        let many: Vec<_> = (1..=8).map(|it| category(&format!("Part {it}"), it)).collect();
        let many = parts(&json!({"categories": many}));
        assert_eq!((many.len(), many[0].tokens, many[5].name.as_ref()), (6, 8, "Other"));
        assert_eq!(many.iter().map(|it| it.tokens).sum::<u64>(), 36);
        assert!(parts(&json!({})).is_empty());
    }

    #[test]
    fn compresses_only_a_chat_that_rests() {
        assert_eq!(Now::default().why_not(), None);
        for now in [
            Now { is_offline: true, ..Now::default() },
            Now { is_compressing: true, ..Now::default() },
            Now { is_unread: true, ..Now::default() },
            Now { is_empty: true, ..Now::default() },
            Now { asks: true, ..Now::default() },
            Now { is_working: true, ..Now::default() },
            Now { is_lost: true, ..Now::default() },
            Now { has_queue: true, ..Now::default() },
            Now { is_sending: true, ..Now::default() },
            Now { is_changing_model: true, ..Now::default() },
        ] {
            assert!(now.why_not().is_some());
        }
        // A question matters more than the turn that asks it.
        let now = Now { asks: true, is_working: true, ..Now::default() };
        assert_eq!(now.why_not(), Some("Hermes waits for your answer."));
    }

    #[test]
    fn asks_for_the_number_only_while_the_chat_rests() {
        assert!(Now::default().can_ask_fill());
        // These don't stop it: they say nothing about a turn that runs.
        assert!(Now { is_lost: true, has_queue: true, ..Now::default() }.can_ask_fill());
        for now in [
            Now { is_offline: true, ..Now::default() },
            Now { is_compressing: true, ..Now::default() },
            Now { is_unread: true, ..Now::default() },
            Now { is_empty: true, ..Now::default() },
            Now { asks: true, ..Now::default() },
            Now { is_working: true, ..Now::default() },
            Now { is_sending: true, ..Now::default() },
            Now { is_changing_model: true, ..Now::default() },
        ] {
            assert!(!now.can_ask_fill());
        }
    }

    #[test]
    fn says_what_came_of_it() {
        let read = |summary: Value| Outcome::parse(&json!({"status": "noop", "summary": summary}));
        let line = "Approx request size: ~180,400 → ~40,000 tokens";
        let done = Outcome::parse(
            &json!({"target_session_id": "a", "summary": {"noop": false, "token_line": line}}),
        );
        assert_eq!(done, Outcome::Done("Compressed: 180K to 40K tokens".into()));
        // A chat of a messenger has no summary.
        let done = Outcome::parse(&json!({"status": "compressed", "lines": ["Compressed"]}));
        assert_eq!(done, Outcome::Done("Compressed".into()));
        // Hermes marks all of these as `noop` too.
        assert!(matches!(read(json!({"noop": true})), Outcome::Done(text) if text.starts_with("Nothing")));
        let grows = read(json!({"noop": true, "refused_would_grow": true}));
        assert!(matches!(grows, Outcome::Done(text) if text.contains("longer")));
        let aborted =
            read(json!({"noop": true, "aborted": true, "note": "Summary failed. Reason: HTTP 429"}));
        assert!(matches!(aborted, Outcome::Failed(text) if text.ends_with("HTTP 429")));
        let blocked = read(json!({"aborted": true, "blocked_by_data_policy": true}));
        assert!(matches!(blocked, Outcome::Failed(text) if text.contains("data policy")));
        assert_eq!(estimates("Approx request size: ~2,100 tokens (unchanged)"), [2100]);
    }

    #[test]
    fn a_refusal_is_a_failure_only_if_it_is_sure() {
        let refusal = |code, message: &str, data| Refusal { code, message: message.into(), data };
        assert_eq!(Outcome::refused(&refusal(5001, "storage_unavailable", Value::Null)), Outcome::Unknown);
        assert_eq!(Outcome::refused(&refusal(-32603, "internal error", Value::Null)), Outcome::Unknown);
        let busy = refusal(4001, "session_busy", json!({"field": "compression"}));
        assert!(is_compressing(&busy) && !is_compressing(&refusal(4001, "session_busy", json!({}))));
        assert!(matches!(Outcome::refused(&busy), Outcome::Failed(text) if text.contains("already")));
        let failed = refusal(4001, "compression_failed", json!({"detail": "No answer"}));
        assert_eq!(Outcome::refused(&failed), Outcome::Failed("Not compressed. No answer".into()));
    }

    #[test]
    fn finds_out_whether_a_chat_was_compressed() {
        let updated = |payload| event("session.updated", payload);
        let done = json!({"operation": "compress", "target_session_id": "a", "summary": {}});
        assert!(has_compressed(&updated(done)));
        assert!(!has_compressed(&updated(json!({"operation": "compress", "status": "noop"}))));
        assert!(!has_compressed(&updated(json!({"operation": "rewind", "target_session_id": "a"}))));
        let rows =
            [json!({"row_id": 4, "row_kind": "compaction"}), json!({"row_id": 9, "row_kind": "message"})];
        assert_eq!((last_summary(&rows), last_summary(&rows[1..])), (Some(4), None));
        assert!(last_summary(&rows) > None);
    }
}
