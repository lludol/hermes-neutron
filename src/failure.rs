//! Why a turn failed, and when it may work again. It knows nothing of the UI or of the connection.
//!
//! All of it is what Hermes says in its own fields. The text of an error is never searched for words, since each
//! provider writes something else.

use crate::ago::when;
use jiff::{Timestamp, tz::TimeZone};
use serde_json::Value;

/// A limit that ends sooner is about how many requests come at once. An allowance takes longer to come back.
const ALLOWANCE: f64 = 5. * MINUTE;

const MINUTE: f64 = 60.;

/// Until here, the time that is left is counted down. Further away, a time of day says more.
const COUNTED: f64 = 6. * 60. * MINUTE;

/// What can go away by itself.
const PASSING: [&str; 7] = [
    "overloaded",
    "free_tier_at_capacity",
    "server_error",
    "free_tier_outage",
    "timeout",
    "stream_drop",
    "truncated",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// The allowance of a plan is used up.
    Usage,
    /// There were too many requests at once.
    Rate,
    /// The account has no credits, or can't be billed. Hermes isn't always sure which account it was.
    Credits { is_sure: bool },
    /// Something else that can go away by itself.
    Other(Reason),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reason {
    Overloaded,
    Broken,
    Slow,
    CutOff,
    /// The reply ended early. It can have reached the most that the model writes at once, but Hermes says the
    /// same if a tool call arrived incomplete, or if the model repeated itself.
    Unfinished,
    Unknown,
}

/// A model that still works, as Hermes says.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub provider: String,
    pub model: String,
    pub name: String,
}

/// The turn that failed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Turn {
    /// The gateway's number for the message that it answers.
    pub row: Option<i64>,
    /// All rows that it has stored, if Hermes said so.
    pub rows: Vec<i64>,
    /// It answers a message of the user, which can be sent again as it is.
    pub is_question: bool,
    /// It answers a message with news of Hermes in it, which would be gone if the message was sent again.
    pub has_news: bool,
    /// It used tools, whose work is still there.
    pub has_worked: bool,
    /// Its reply had begun.
    pub has_written: bool,
    /// The message may have got an answer, and something else failed after it.
    pub is_unsure: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub kind: Kind,
    /// How Hermes calls the provider.
    pub provider: Option<String>,
    /// How people call it, if Hermes says so.
    pub label: Option<String>,
    pub model: Option<String>,
    /// Which allowance it is.
    period: Option<&'static str>,
    /// In seconds since the Unix epoch.
    pub resets_at: Option<f64>,
    /// Where the user can pay. It is always `https`.
    pub billing_url: Option<String>,
    pub suggestion: Option<Suggestion>,
    /// Hermes left out when the limit ends, so nobody knows whether that is soon.
    has_no_end: bool,
    /// A sentence of Hermes for the user.
    said: Option<String>,
    /// All that Hermes said.
    pub text: String,
    pub turn: Turn,
}

/// The provider that refused the sign-in of Hermes, if that is why a turn failed. The same message works only after a
/// new one, so this is no `Failure`.
pub fn refused_by(value: &Value) -> Option<String> {
    let surface = &value["error_surface"];
    string(surface, "provider").filter(|_| surface["layer"] == "auth").map(str::to_owned)
}

impl Failure {
    /// Reads what Hermes says about a failed turn, in an event or in a stored row. `at` is when it failed.
    /// There is none if Hermes says too little, or if the same message would only fail again.
    pub fn parse(value: &Value, text: String, at: f64) -> Option<Self> {
        let (surface, billing) = (&value["error_surface"], &value["billing"]);
        // An older Hermes has only the block for the credits, or only the name of the reason.
        let code = [string(surface, "code"), string(value, "failure_reason")];
        let code = code.into_iter().flatten().next().or(billing.is_object().then_some("billing"))?;
        let limit = &surface["usage_limit"];
        let resets_at = surface["resets_at"].as_f64().or(limit["resets_at_ms"].as_f64().map(|it| it / 1000.));
        let resets_at = resets_at.filter(|it| *it > 0.);
        // Hermes 1.1.0 calls no turn that used tools retryable, and leaves out when the limit ends. The codes
        // below still say what happened, and the card warns before the tools are used again.
        let has_worked = surface["tools_may_have_run"] == true;
        let can_pass = surface["retryable"] == true || has_worked && PASSING.contains(&code);
        let is_unsure = code == "billing_unverified" || billing["unverified"] == true;
        let kind = match code {
            "usage_window" | "free_plan_limit" => Kind::Usage,
            // Somebody between Hermes and the model has a limit, and not the user.
            "upstream_rate_limit" => Kind::Rate,
            "rate_limit" | "free_tier_rate_limited" => {
                match resets_at.is_some_and(|it| it - at > ALLOWANCE) {
                    true => Kind::Usage,
                    false => Kind::Rate,
                }
            }
            "billing" | "billing_unverified" => Kind::Credits { is_sure: !is_unsure },
            // The message may still get its turn, or needs another login first.
            "SESSION_OWNER_UNCONFIRMED" => return None,
            _ if !can_pass || surface["layer"] == "auth" => return None,
            "overloaded" | "free_tier_at_capacity" => Kind::Other(Reason::Overloaded),
            "server_error" | "free_tier_outage" => Kind::Other(Reason::Broken),
            "timeout" => Kind::Other(Reason::Slow),
            "stream_drop" => Kind::Other(Reason::CutOff),
            "truncated" => Kind::Other(Reason::Unfinished),
            _ => Kind::Other(Reason::Unknown),
        };
        let either = |key| string(surface, key).or(string(billing, key)).map(str::to_owned);
        let period = match string(limit, "limit_name") {
            Some("daily") => Some("daily"),
            Some("weekly") => Some("weekly"),
            Some("monthly") => Some("monthly"),
            _ => None,
        };
        Some(Self {
            kind,
            provider: either("provider"),
            label: either("provider_label"),
            model: either("model"),
            period,
            resets_at,
            billing_url: either("billing_url").filter(|url| is_web_page(url)),
            suggestion: limit["suggestions"].as_array().into_iter().flatten().find_map(Suggestion::parse),
            said: string(surface, "message").map(str::to_owned),
            has_no_end: has_worked && resets_at.is_none(),
            text,
            turn: Turn { has_worked, ..Turn::default() },
        })
    }

    pub fn is_limit(&self) -> bool {
        matches!(self.kind, Kind::Usage | Kind::Rate)
    }

    /// Whether the message of the user can be sent again instead of this turn. That would throw away what
    /// Hermes can go on from.
    pub fn can_retry(&self) -> bool {
        self.turn.is_question && !self.turn.is_unsure && !self.can_go_on()
    }

    /// Whether Hermes can go on from here. The reply only ended early, and something of it is there, or the message
    /// can't be sent again without a loss.
    pub fn can_go_on(&self) -> bool {
        let is_begun = self.turn.has_written || self.turn.has_worked;
        self.kind == Kind::Other(Reason::Unfinished) && is_begun || self.turn.has_news && !self.turn.is_unsure
    }

    pub fn title(&self) -> &'static str {
        match self.kind {
            Kind::Usage => "Usage limit reached",
            Kind::Rate => "Rate limited",
            Kind::Credits { is_sure: true } => "No credits left",
            Kind::Credits { is_sure: false } => "Payment problem",
            Kind::Other(Reason::Unfinished) => "The reply isn't complete",
            Kind::Other(_) => "Hermes couldn't answer",
        }
    }

    /// Says what happened in one line. `name` is that of the provider. There is none if only the error itself
    /// says it.
    pub fn line(&self, name: Option<&str>) -> Option<String> {
        let who = name.unwrap_or("The provider");
        Some(match self.kind {
            Kind::Usage => {
                let words = [self.period, name, Some("allowance")].into_iter().flatten().collect::<Vec<_>>();
                format!("You have used your {} for now.", words.join(" "))
            }
            Kind::Rate if self.has_no_end => {
                format!("{who} is limiting requests. Hermes doesn't say until when.")
            }
            Kind::Rate => format!("{who} is limiting requests right now."),
            Kind::Credits { is_sure: true } => {
                format!("{who} says that your account has no credits left or can't be billed.")
            }
            Kind::Credits { is_sure: false } => {
                format!(
                    "{who} refused this, maybe since your account has no credits left or can't be billed."
                )
            }
            Kind::Other(Reason::Overloaded) => format!("{who} is overloaded right now."),
            Kind::Other(Reason::Broken) => format!("{who} has a problem right now."),
            Kind::Other(Reason::Slow) => format!("{who} took too long to answer."),
            Kind::Other(Reason::CutOff) => {
                format!("The connection from Hermes to {} broke off.", name.unwrap_or("the provider"))
            }
            Kind::Other(Reason::Unfinished) => "The reply stopped before it was finished.".into(),
            Kind::Other(Reason::Unknown) => return self.said.clone(),
        })
    }

    pub fn of(self, turn: Turn) -> Self {
        let has_worked = turn.has_worked || self.turn.has_worked;
        Self { turn: Turn { has_worked, ..turn }, ..self }
    }

    /// Takes over what only the live event of the same turn said.
    pub fn complete_with(&mut self, live: &Self) {
        self.billing_url = self.billing_url.take().or_else(|| live.billing_url.clone());
        self.label = self.label.take().or_else(|| live.label.clone());
        if self.turn.row.is_none() {
            // The message is further up than the rows that were read.
            self.turn = live.turn.clone();
        }
        self.turn.rows.clone_from(&live.turn.rows);
    }
}

impl Suggestion {
    fn parse(value: &Value) -> Option<Self> {
        let model = string(value, "model")?.to_owned();
        Some(Self {
            provider: string(value, "provider")?.to_owned(),
            name: string(value, "label").unwrap_or(&model).to_owned(),
            model,
        })
    }
}

/// Says when a limit ends, such as `Resets in 1h 04m` or `Resets tomorrow at 09:00`.
pub fn reset(at: f64, now: f64, zone: &TimeZone) -> String {
    let left = at - now;
    if left <= 0. {
        return "The limit should be over".into();
    }
    if left <= COUNTED {
        let minutes = (left / MINUTE).ceil() as u64;
        return match (minutes / 60, minutes % 60) {
            (0, minutes) => format!("Resets in {minutes}m"),
            (hours, minutes) => format!("Resets in {hours}h {minutes:02}m"),
        };
    }
    let time = |seconds: f64| Timestamp::from_second(seconds as i64).ok();
    let (Some(at), Some(now)) = (time(at), time(now)) else { return "Resets later".into() };
    let when = when(at, now, zone);
    // The names of days and months keep their capital.
    let is_near = when.starts_with("To");
    if is_near { format!("Resets {}", when.to_lowercase()) } else { format!("Resets {when}") }
}

/// Whether a browser can open it safely. Hermes only passes on what the provider wrote.
fn is_web_page(url: &str) -> bool {
    web_host(url).is_some()
}

/// The site of an address, if a browser can open that safely.
pub fn web_host(url: &str) -> Option<&str> {
    let host = url.strip_prefix("https://").and_then(|rest| rest.split(['/', '?', '#']).next());
    let is_plain = !url.contains(|it: char| it.is_whitespace() || it.is_control() || it == '\\');
    host.filter(|host| is_plain && !host.is_empty() && !host.contains('@'))
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().map(str::trim).filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const AT: f64 = 1_800_000_000.;

    fn failure(value: Value) -> Option<Failure> {
        Failure::parse(&value, "HTTP 429".into(), AT)
    }

    #[test]
    fn a_refused_sign_in_names_the_provider() {
        let refused = |layer: &str| {
            let surface =
                json!({"layer": layer, "code": "auth", "retryable": false, "provider": "anthropic"});
            json!({"error_surface": surface})
        };
        assert_eq!(refused_by(&refused("auth")).as_deref(), Some("anthropic"));
        assert_eq!(failure(refused("auth")), None);
        assert_eq!(refused_by(&refused("provider")), None);
        assert_eq!(refused_by(&json!({"error_surface": {"layer": "auth"}})), None);
    }

    fn surface(code: &str, more: Value) -> Failure {
        let mut surface =
            json!({"layer": "provider", "code": code, "retryable": true, "provider": "anthropic"});
        surface.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        failure(json!({"error_surface": surface})).unwrap()
    }

    #[test]
    fn tells_an_allowance_from_too_many_requests() {
        assert_eq!(surface("rate_limit", json!({})).kind, Kind::Rate);
        assert_eq!(surface("rate_limit", json!({"resets_at": AT + 40.})).kind, Kind::Rate);
        assert_eq!(surface("rate_limit", json!({"resets_at": AT + 3840.})).kind, Kind::Usage);
        assert_eq!(surface("rate_limit", json!({"resets_at": 0})).resets_at, None);
        // It is the limit of somebody between Hermes and the model, and not that of the user.
        assert_eq!(surface("upstream_rate_limit", json!({"resets_at": AT + 3840.})).kind, Kind::Rate);
        let plan = json!({"usage_limit": {"limit_name": "weekly", "resets_at_ms": (AT + 60.) * 1000.}});
        let plan = surface("usage_window", plan);
        assert_eq!((plan.kind, plan.resets_at), (Kind::Usage, Some(AT + 60.)));
        assert_eq!(plan.line(Some("Nous")).unwrap(), "You have used your weekly Nous allowance for now.");
        assert_eq!(plan.line(None).unwrap(), "You have used your weekly allowance for now.");
    }

    /// Hermes says the same if a connection broke off, if the model repeats itself, and if the chat is too long.
    #[test]
    fn does_not_say_why_a_reply_ends_early() {
        let line = surface("truncated", json!({})).line(Some("Anthropic")).unwrap();
        assert_eq!(line, "The reply stopped before it was finished.");
    }

    #[test]
    fn offers_only_safe_billing_pages() {
        let url = |url: &str| {
            let billing = json!({"provider_label": "OpenRouter", "billing_url": url});
            let surface = json!({"layer": "billing", "code": "billing", "retryable": false});
            failure(json!({"error_surface": surface, "billing": billing})).unwrap()
        };
        let good = url("https://example.com/credits");
        assert_eq!(good.kind, Kind::Credits { is_sure: true });
        assert_eq!(good.label.as_deref(), Some("OpenRouter"));
        assert_eq!(good.billing_url.as_deref(), Some("https://example.com/credits"));
        for bad in
            ["http://example.com", "file:///etc/passwd", "https://", "https://a@b.com/", "https://a b", ""]
        {
            assert_eq!(url(bad).billing_url, None, "{bad}");
        }
    }

    #[test]
    fn leaves_other_errors_as_they_are() {
        let other = |code: &str, layer: &str, retryable: Value| {
            failure(json!({"error_surface": {"layer": layer, "code": code, "retryable": retryable}}))
        };
        assert!(other("context_overflow", "provider", json!(false)).is_none());
        assert!(other("auth", "auth", json!(true)).is_none());
        assert!(other("SESSION_OWNER_UNCONFIRMED", "gateway", json!(true)).is_none());
        assert!(other("unknown", "provider", Value::Null).is_none());
        // The words in the text say nothing.
        assert!(Failure::parse(&json!({}), "Rate limit reached, no credits".into(), AT).is_none());
        assert!(failure(json!({"error_surface": "billing"})).is_none());
        assert_eq!(
            other("overloaded", "provider", json!(true)).unwrap().kind,
            Kind::Other(Reason::Overloaded)
        );
        let unknown = other("loop_error", "runtime", json!(true)).unwrap();
        assert_eq!((unknown.kind, unknown.line(None)), (Kind::Other(Reason::Unknown), None));
    }

    #[test]
    fn a_turn_that_used_tools_keeps_its_card() {
        let worked = |code: &str, layer: &str| {
            let surface =
                json!({"layer": layer, "code": code, "retryable": false, "tools_may_have_run": true});
            failure(json!({"error_surface": surface}))
        };
        for code in PASSING {
            let failure = worked(code, "provider").unwrap().of(Turn { is_question: true, ..Turn::default() });
            assert!(matches!(failure.kind, Kind::Other(reason) if reason != Reason::Unknown), "{code}");
            assert!(failure.turn.has_worked && failure.can_retry() != failure.can_go_on(), "{code}");
        }
        assert!(worked("truncated", "provider").unwrap().can_go_on());
        for (code, layer) in [("format_error", "provider"), ("timeout", "auth"), ("unknown", "provider")] {
            assert!(worked(code, layer).is_none(), "{code}");
        }
        let limit = worked("rate_limit", "provider").unwrap();
        assert_eq!(limit.kind, Kind::Rate);
        assert_eq!(
            limit.line(Some("Anthropic")).unwrap(),
            "Anthropic is limiting requests. Hermes doesn't say until when."
        );
    }

    #[test]
    fn reads_what_an_older_hermes_says() {
        assert_eq!(failure(json!({"failure_reason": "rate_limit"})).unwrap().kind, Kind::Rate);
        assert!(failure(json!({"failure_reason": "timeout"})).is_none());
        let billing = failure(json!({"billing": {"provider": "openrouter", "unverified": true}})).unwrap();
        assert_eq!(billing.kind, Kind::Credits { is_sure: false });
    }

    #[test]
    fn takes_the_first_model_that_works() {
        let limit = json!({"usage_limit": {"suggestions": [{"label": "None"},
            {"model": "a/b", "label": "Model B", "provider": "nous", "note": "free"}]}});
        let suggestion = surface("usage_window", limit).suggestion.unwrap();
        assert_eq!((suggestion.model.as_str(), suggestion.name.as_str()), ("a/b", "Model B"));
        assert_eq!(surface("usage_window", json!({"usage_limit": null})).suggestion, None);
    }

    #[test]
    fn says_when_a_limit_ends() {
        // A Friday at 08:00.
        let after = |seconds: f64| reset(AT + seconds, AT, &TimeZone::UTC);
        assert_eq!(after(-1.), "The limit should be over");
        assert_eq!(after(0.), "The limit should be over");
        assert_eq!(after(1.), "Resets in 1m");
        assert_eq!(after(3600.), "Resets in 1h 00m");
        assert_eq!(after(3840.), "Resets in 1h 04m");
        assert_eq!(after(3839.), "Resets in 1h 04m", "it changes once a minute");
        assert_eq!(after(3780.), "Resets in 1h 03m");
        assert_eq!(after(7. * 3600.), "Resets today at 15:00");
        assert_eq!(after(24. * 3600.), "Resets tomorrow at 08:00");
        assert_eq!(after(4. * 86400.), "Resets Tue 19 Jan at 08:00");
        assert_eq!(after(f64::MAX), "Resets later");
    }
}
