//! What the app asks Hermes about its usage, and what the answers mean.

use super::sums::{Day, Model, Use};
use crate::{
    api::{Request, Session, escape},
    aside::About,
    ids::ProfileId,
    routines::calls::{Answer, refusal, send},
};
use gpui::SharedString;
use serde_json::Value;
use std::time::Duration;
use ureq::http::Method;

/// Hermes reads all chats of the time, and a machine can be slow.
const PATIENCE: Duration = Duration::from_secs(60);

/// The models that a profile used, with all helper work, and those that it only began a chat with.
#[derive(Debug, PartialEq)]
pub struct Models {
    pub models: Vec<Model>,
    pub chats: u64,
}

/// Asks in the threads for what can take long. If nobody waits for the answer any more, the question doesn't go out.
pub async fn ask(session: &Session, request: Request) -> Answer {
    let answer = session.aside(About::Usage, move |session| send(session, &request)).await;
    answer.unwrap_or_else(|_| Answer::Lost {
        may_have_arrived: true,
        why: "The app couldn't wait for Hermes.".into(),
    })
}

fn request(path: String) -> Request {
    Request { method: Method::GET, path, body: None, patience: Some(PATIENCE) }
}

pub fn models(profile: &ProfileId, days: i64) -> Request {
    request(format!("/api/analytics/models?days={days}&profile={}", escape(profile)))
}

pub fn days(profile: &ProfileId, days: i64) -> Request {
    request(format!("/api/analytics/usage?days={days}&profile={}", escape(profile)))
}

/// Asks whether Hermes counts its usage. It takes no 0, so it refuses this before it reads anything.
pub fn probe() -> Request {
    request("/api/analytics/models?days=0".into())
}

/// The answer to `probe`, if there was one.
pub fn is_offered(answer: &Answer) -> Option<bool> {
    match answer {
        Answer::Said(200, answer) => Some(answer["models"].is_array()),
        Answer::Said(422, _) => Some(true),
        Answer::Said(_, answer) if is_other_profile(answer) => Some(true),
        Answer::Said(408 | 429, _) => None,
        // An older Hermes answers with its web page or not at all, and some logins may not see it.
        Answer::Said(200..500, _) => Some(false),
        Answer::Said(..) | Answer::Lost { .. } => None,
    }
}

pub fn read_models(answer: Answer) -> Result<Models, SharedString> {
    if is_unused(&answer) {
        return Ok(Models { models: Vec::new(), chats: 0 });
    }
    let answer = read(answer)?;
    let rows = answer["models"].as_array().ok_or(UNREADABLE)?;
    let model = |row: &Value| {
        let text = |key: &str| SharedString::from(row[key].as_str().unwrap_or_default().to_owned());
        Some(Model { name: text("model"), provider: text("provider"), used: used(row)? })
    };
    let models = rows.iter().map(model).collect::<Option<Vec<_>>>().ok_or(UNREADABLE)?;
    let chats = number(&answer["totals"], "total_sessions").ok_or(UNREADABLE)?;
    // A chat that never got an answer has a model too. With its provider, it still says whose the model is.
    let is_useful = |it: &Model| it.used != Use::default() || !it.provider.is_empty();
    let models = models.into_iter().filter(is_useful).collect();
    Ok(Models { models, chats })
}

pub fn read_days(answer: Answer) -> Result<Vec<Day>, SharedString> {
    if is_unused(&answer) {
        return Ok(Vec::new());
    }
    let answer = read(answer)?;
    let rows = answer["daily"].as_array().ok_or(UNREADABLE)?;
    let day = |row: &Value| {
        Some(Day {
            date: row["day"].as_str()?.parse().ok()?,
            chats: number(row, "sessions")?,
            used: used(row)?,
        })
    };
    Ok(rows.iter().map(day).collect::<Option<_>>().ok_or(UNREADABLE)?)
}

const UNREADABLE: &str = "Hermes sent something that this app doesn't understand.";

fn read(answer: Answer) -> Result<Value, SharedString> {
    match answer {
        Answer::Said(200, answer) => Ok(answer),
        Answer::Said(_, answer) if is_other_profile(&answer) => {
            Err("This login is for another profile.".into())
        }
        Answer::Said(status, answer) => Err(refusal(status, &answer).into()),
        Answer::Lost { why, .. } => Err(why.into()),
    }
}

/// A profile that never had a chat has no file for them, so it has used nothing.
fn is_unused(answer: &Answer) -> bool {
    let Answer::Said(503, answer) = answer else { return false };
    answer["detail"].as_str().is_some_and(|why| why.starts_with("Session store is not initialized"))
}

/// A login can be bound to one profile.
fn is_other_profile(answer: &Value) -> bool {
    answer["detail"] == "profile_mismatch"
}

/// The numbers of a model or a day. One that is missing isn't 0.
fn used(row: &Value) -> Option<Use> {
    let [input, cached] = [number(row, "input_tokens")?, number(row, "cache_read_tokens")?];
    let [output, calls] = [number(row, "output_tokens")?, number(row, "api_calls")?];
    Some(Use::new([input, cached, output, calls], row["estimated_cost"].as_f64()?))
}

/// A sum of the database, which is null if nothing was counted.
fn number(row: &Value, key: &str) -> Option<u64> {
    let value = row.get(key)?;
    if value.is_null() { Some(0) } else { value.as_u64() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::sums::Price;
    use serde_json::json;

    fn said(status: u16, answer: Value) -> Answer {
        Answer::Said(status, answer)
    }

    fn row(model: &str, provider: &str, tokens: [u64; 3], cost: f64) -> Value {
        json!({"model": model, "provider": provider, "input_tokens": tokens[0], "cache_read_tokens": tokens[1],
            "output_tokens": tokens[2], "reasoning_tokens": 7, "estimated_cost": cost, "actual_cost": 0,
            "sessions": 3, "api_calls": 12, "tool_calls": 5, "last_used_at": 1.5, "avg_tokens_per_session": 2.5,
            "capabilities": {}})
    }

    #[test]
    fn asks_for_one_profile() {
        assert_eq!(models(&"my work".into(), 25).path, "/api/analytics/models?days=25&profile=my%20work");
        assert_eq!(days(&"work".into(), 7).path, "/api/analytics/usage?days=7&profile=work");
    }

    #[test]
    fn reads_the_models() {
        let rows = [
            row("opus", "anthropic", [5, 100, 10], 1.5),
            row("grok", "", [5, 0, 1], 0.),
            row("new", "", [0; 3], 0.),
        ];
        let mut rows =
            json!({"models": rows, "totals": {"total_sessions": 40, "distinct_models": 3}, "period_days": 7});
        rows["models"][2]["api_calls"] = 0.into();
        let read = read_models(said(200, rows)).unwrap();
        assert_eq!((read.models.len(), read.chats), (2, 40));
        assert_eq!((read.models[0].used.tokens(), read.models[0].used.calls), (115, 12));
        assert_eq!(read.models[1].used.price(), Price::Unknown);
        let mut idle = row("new", "xai", [0; 3], 0.);
        idle["api_calls"] = 0.into();
        let idle =
            read_models(said(200, json!({"models": [idle], "totals": {"total_sessions": 1}}))).unwrap();
        assert_eq!((idle.models[0].provider.as_ref(), idle.models[0].used), ("xai", Use::default()));
        let nothing =
            json!({"models": [], "totals": {"total_input": null, "total_sessions": 0}, "period_days": 7});
        assert_eq!(read_models(said(200, nothing)), Ok(Models { models: Vec::new(), chats: 0 }));
    }

    #[test]
    fn reads_the_days() {
        let mut row = row("", "", [5, 100, 10], 1.5);
        row["day"] = "2026-12-24".into();
        let read = read_days(said(200, json!({"daily": [row]}))).unwrap();
        assert_eq!((read[0].date.to_string().as_str(), read[0].chats), ("2026-12-24", 3));
        assert_eq!(read_days(said(200, json!({"daily": []}))), Ok(Vec::new()));
    }

    #[test]
    fn a_missing_number_is_not_nothing() {
        let mut row = row("opus", "", [1; 3], 1.);
        row.as_object_mut().unwrap().remove("cache_read_tokens");
        let answer = json!({"models": [row], "totals": {"total_sessions": 1}});
        assert_eq!(read_models(said(200, answer)), Err(UNREADABLE.into()));
        assert_eq!(read_models(said(200, Value::Null)), Err(UNREADABLE.into()));
        assert_eq!(read_days(said(200, json!({"daily": [{"day": "?"}]}))), Err(UNREADABLE.into()));
    }

    #[test]
    fn says_why_there_are_no_numbers() {
        let why = |status, detail: &str| read_days(said(status, json!({"detail": detail}))).unwrap_err();
        assert_eq!(why(403, "profile_mismatch"), "This login is for another profile.");
        assert_eq!(why(403, "Forbidden"), "This login may not do that.");
        assert_eq!(why(404, "Profile 'x' does not exist."), "Hermes says: Profile 'x' does not exist.");
        let lost = Answer::Lost { may_have_arrived: true, why: "Oh.".into() };
        assert_eq!(read_days(lost), Err("Oh.".into()));
    }

    #[test]
    fn a_profile_without_chats_has_used_nothing() {
        let said = |detail: &str| said(503, json!({"detail": detail}));
        let new = "Session store is not initialized. Start this profile's gateway to initialize it.";
        assert_eq!(read_models(said(new)), Ok(Models { models: Vec::new(), chats: 0 }));
        assert_eq!(read_days(said(new)), Ok(Vec::new()));
        assert!(read_models(said("state.db is damaged.")).is_err(), "its numbers are missing");
        assert!(read_days(said("state.db is damaged.")).is_err());
    }

    #[test]
    fn knows_whether_hermes_counts() {
        let unknown = json!({"detail": "No such API endpoint: /api/analytics/models"});
        assert_eq!(
            is_offered(&said(422, json!({"detail": [{"msg": "Input should be greater"}]}))),
            Some(true)
        );
        assert_eq!(is_offered(&said(200, json!({"models": []}))), Some(true));
        for answer in [said(404, unknown), said(200, Value::Null), said(403, Value::Null)] {
            assert_eq!(is_offered(&answer), Some(false));
        }
        assert_eq!(is_offered(&said(403, json!({"detail": "profile_mismatch"}))), Some(true));
        assert_eq!(is_offered(&said(503, Value::Null)), None);
        assert_eq!(is_offered(&Answer::Lost { may_have_arrived: true, why: "Oh.".into() }), None);
    }
}
