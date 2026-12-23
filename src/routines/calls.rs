//! What the app asks Hermes about routines, and what the answers mean.

use crate::{
    api::{Request, Session, escape},
    chat::ChatKey,
    transcript::one_line,
};
use gpui::SharedString;
use serde_json::{Value, json};
use std::{io::ErrorKind, time::Duration};
use ureq::{Timeout, http::Method};

/// Hermes answers only when a run that was started is over.
const LONGEST_RUN: Duration = Duration::from_secs(24 * 60 * 60);

/// What came back.
#[derive(Debug, PartialEq)]
pub enum Answer {
    Said(u16, Value),
    /// There is no answer. If it `may_have_arrived`, Hermes can have done what it was told.
    Lost {
        may_have_arrived: bool,
        why: String,
    },
}

/// Whether an error came before anything was sent.
fn is_unsent(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::BadUri(_) => true,
        ureq::Error::Timeout(timeout) => matches!(timeout, Timeout::Resolve | Timeout::Connect),
        ureq::Error::Io(error) => error.kind() == ErrorKind::ConnectionRefused,
        _ => false,
    }
}

/// Sends a request, which blocks. It goes out once more only if Hermes refused it because the login had ended.
pub fn send(session: &Session, request: &Request) -> Answer {
    let answer = session.run(|client| match client.send(request) {
        Ok((status, answer)) => Ok(Answer::Said(status, answer)),
        Err(ureq::Error::StatusCode(401)) => Err(ureq::Error::StatusCode(401)),
        Err(error) => Ok(Answer::Lost {
            may_have_arrived: !is_unsent(&error),
            why: format!("Can't reach Hermes: {error}."),
        }),
    });
    // There is no login then, and nothing was sent with one.
    answer.unwrap_or_else(|error| Answer::Lost { may_have_arrived: false, why: error.to_string() })
}

fn request(method: Method, path: &str, profile: &str, body: Option<Value>) -> Request {
    let mark = if path.contains('?') { '&' } else { '?' };
    let path = format!("/api/cron{path}{mark}profile={}", escape(profile));
    Request { method, path, body, patience: None }
}

pub fn list(profile: &str) -> Request {
    request(Method::GET, "/jobs", profile, None)
}

pub fn runs(key: &ChatKey, limit: usize) -> Request {
    request(Method::GET, &format!("/jobs/{}/runs?limit={limit}", escape(&key.id)), &key.profile, None)
}

pub fn targets(profile: &str) -> Request {
    request(Method::GET, "/delivery-targets", profile, None)
}

pub fn create(profile: &str, body: Value) -> Request {
    request(Method::POST, "/jobs", profile, Some(body))
}

pub fn update(key: &ChatKey, changes: Value) -> Request {
    let body = json!({"updates": changes});
    request(Method::PUT, &format!("/jobs/{}", escape(&key.id)), &key.profile, Some(body))
}

pub fn delete(key: &ChatKey) -> Request {
    request(Method::DELETE, &format!("/jobs/{}", escape(&key.id)), &key.profile, None)
}

fn act(key: &ChatKey, what: &str) -> Request {
    request(Method::POST, &format!("/jobs/{}/{what}", escape(&key.id)), &key.profile, None)
}

pub fn switch(key: &ChatKey, is_paused: bool) -> Request {
    act(key, if is_paused { "pause" } else { "resume" })
}

/// Starts a run now. Its answer can take as long as the run does.
pub fn start(key: &ChatKey) -> Request {
    Request { patience: Some(LONGEST_RUN), ..act(key, "trigger") }
}

/// The routines of a profile, or why there are none.
#[derive(Debug, PartialEq)]
pub enum Listed {
    Jobs(Vec<Value>),
    /// This Hermes knows no routines.
    Unknown,
    /// It has nothing for this profile, which says nothing about the others.
    NotServed,
    /// Hermes refuses it. It may be different later if that `can_pass`.
    Refused {
        why: String,
        can_pass: bool,
        /// It gave a reason of its own, so it knows routines.
        is_known: bool,
    },
    Lost(String),
}

pub fn listed(answer: Answer) -> Listed {
    match answer {
        Answer::Said(200, Value::Array(jobs)) => Listed::Jobs(jobs),
        // An older Hermes answers with its web page.
        Answer::Said(200..300 | 405, _) => Listed::Unknown,
        Answer::Said(404, answer) => match detail(&answer) {
            Some(detail) if detail.contains("rofile") => Listed::NotServed,
            _ => Listed::Unknown,
        },
        Answer::Said(409, _) => Listed::NotServed,
        Answer::Said(status, answer) => {
            let is_known = status != 403 && detail(&answer).is_some();
            Listed::Refused {
                why: refusal(status, &answer),
                can_pass: status >= 500 || status == 429,
                is_known,
            }
        }
        Answer::Lost { why, .. } => Listed::Lost(why),
    }
}

/// What Hermes says about a refusal.
fn detail(answer: &Value) -> Option<String> {
    let detail = &answer["detail"];
    // Some come with more than a text, and what the app sent wrong as a list.
    let text = [detail, &detail["error"], &detail["message"], &detail[0]["msg"], &answer["error"]];
    text.into_iter().find_map(Value::as_str).map(one_line).filter(|text| !text.is_empty())
}

/// Why Hermes refused something, in plain words.
pub fn refusal(status: u16, answer: &Value) -> String {
    match (status, detail(answer)) {
        (403, _) => "This login may not do that.".into(),
        (404, Some(detail)) if detail == "Job not found" => "Hermes doesn't have it any more.".into(),
        (_, Some(detail)) => format!("Hermes says: {detail}"),
        (_, None) => format!("Hermes failed with the error {status}."),
    }
}

/// How a change went.
#[derive(Debug, PartialEq)]
pub enum Changed {
    Done(Value),
    /// Hermes doesn't have the routine any more.
    Gone,
    /// It didn't happen.
    Refused(String),
    /// Nobody knows whether it happened.
    Unknown(String),
}

pub fn changed(answer: Answer) -> Changed {
    match answer {
        Answer::Said(200..300, answer) => Changed::Done(answer),
        Answer::Said(404, answer) if detail(&answer).as_deref() == Some("Job not found") => Changed::Gone,
        Answer::Said(status, answer) => Changed::Refused(refusal(status, &answer)),
        Answer::Lost { may_have_arrived: true, why } => Changed::Unknown(why),
        Answer::Lost { may_have_arrived: false, why } => Changed::Refused(why),
    }
}

/// How it went to make a routine.
#[derive(Debug, PartialEq)]
pub enum Created {
    Done {
        id: SharedString,
        /// The routine, if Hermes gave it.
        job: Value,
        /// Hermes has it, but it won't run on its own.
        problem: Option<String>,
    },
    /// Hermes doesn't know the zone of the user.
    NoZone,
    Refused(String),
    Unknown(String),
}

pub fn created(answer: Answer) -> Created {
    let id = |id: &Value| id.as_str().filter(|id| !id.is_empty()).map(|id| id.to_owned().into());
    if let Answer::Said(status, answer) = &answer {
        let saved = &answer["detail"];
        if (200..300).contains(status)
            && let Some(id) = id(&answer["id"])
        {
            return Created::Done { id, job: answer.clone(), problem: None };
        }
        if saved["job_saved"] == true
            && let Some(id) = id(&saved["job_id"])
        {
            return Created::Done { id, job: Value::Null, problem: Some(refusal(*status, answer)) };
        }
        if *status == 400 && detail(answer).is_some_and(|detail| detail.contains("Unknown timezone")) {
            return Created::NoZone;
        }
    }
    match changed(answer) {
        Changed::Done(_) => Created::Unknown("Hermes gave no clear answer.".into()),
        Changed::Gone => Created::Refused("Hermes doesn't have it any more.".into()),
        Changed::Refused(why) => Created::Refused(why),
        Changed::Unknown(why) => Created::Unknown(why),
    }
}

/// What became of a run that the user started.
#[derive(Debug, PartialEq)]
pub enum Started {
    /// It ran. The routine itself says how that went.
    Done,
    /// It runs already, so there is no second one.
    Busy,
    Refused(String),
    /// It may have started, which costs money, so it must not be started again without a look.
    Unknown(String),
}

pub fn started(answer: Answer) -> Started {
    match &answer {
        Answer::Said(409, it) if detail(it).is_some_and(|it| it.contains("already running")) => {
            return Started::Busy;
        }
        // The part of Hermes that runs it didn't answer.
        Answer::Said(503, it) if detail(it).is_some_and(|it| it.contains("control_socket_no_answer")) => {
            return Started::Unknown("Hermes didn't answer.".into());
        }
        // Something between here and Hermes gave up, and Hermes may go on.
        Answer::Said(502 | 504, _) => return Started::Unknown("Hermes didn't answer.".into()),
        _ => {}
    }
    match changed(answer) {
        Changed::Done(_) => Started::Done,
        Changed::Gone => Started::Refused("Hermes doesn't have it any more.".into()),
        Changed::Refused(why) => Started::Refused(why),
        Changed::Unknown(why) => Started::Unknown(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(status: u16, detail: Value) -> Answer {
        Answer::Said(status, json!({"detail": detail}))
    }

    fn lost(may_have_arrived: bool) -> Answer {
        Answer::Lost { may_have_arrived, why: "Oh".into() }
    }

    #[test]
    fn names_the_profile_in_each_call() {
        let key = ChatKey { machine: "m".into(), profile: "my work".into(), id: "a/1".into() };
        assert_eq!(list("work").path, "/api/cron/jobs?profile=work");
        assert_eq!(runs(&key, 20).path, "/api/cron/jobs/a%2F1/runs?limit=20&profile=my%20work");
        assert_eq!(switch(&key, true).path, "/api/cron/jobs/a%2F1/pause?profile=my%20work");
        assert_eq!(start(&key).path, "/api/cron/jobs/a%2F1/trigger?profile=my%20work");
        assert!(start(&key).patience.is_some() && list("work").patience.is_none());
        assert_eq!(update(&key, json!({"name": "A"})).body, Some(json!({"updates": {"name": "A"}})));
    }

    #[test]
    fn knows_a_hermes_without_routines() {
        assert_eq!(listed(Answer::Said(200, json!([1]))), Listed::Jobs(vec![json!(1)]));
        assert_eq!(listed(said(404, json!("Not Found"))), Listed::Unknown);
        assert_eq!(listed(Answer::Said(200, Value::Null)), Listed::Unknown);
        assert_eq!(listed(said(404, json!("Profile 'x' does not exist."))), Listed::NotServed);
        let refused = |why: &str, can_pass, is_known| Listed::Refused { why: why.into(), can_pass, is_known };
        assert_eq!(listed(said(403, json!("no"))), refused("This login may not do that.", false, false));
        assert_eq!(listed(said(500, json!("Busy"))), refused("Hermes says: Busy", true, true));
        assert_eq!(
            listed(Answer::Said(502, Value::Null)),
            refused("Hermes failed with the error 502.", true, false)
        );
        assert_eq!(listed(lost(false)), Listed::Lost("Oh".into()));
    }

    #[test]
    fn knows_whether_a_change_happened() {
        assert_eq!(changed(Answer::Said(200, json!({"id": "a"}))), Changed::Done(json!({"id": "a"})));
        assert_eq!(changed(said(404, json!("Job not found"))), Changed::Gone);
        assert_eq!(
            changed(said(400, json!("Bad\nschedule"))),
            Changed::Refused("Hermes says: Bad schedule".into())
        );
        let invalid = json!([{"loc": ["body"], "msg": "Field required"}]);
        assert_eq!(changed(said(422, invalid)), Changed::Refused("Hermes says: Field required".into()));
        assert_eq!(changed(lost(true)), Changed::Unknown("Oh".into()));
        assert_eq!(changed(lost(false)), Changed::Refused("Oh".into()));
    }

    #[test]
    fn never_makes_a_routine_twice() {
        let done = |job, problem: Option<&str>| Created::Done {
            id: "a1".into(),
            job,
            problem: problem.map(str::to_owned),
        };
        let job = json!({"id": "a1"});
        assert_eq!(created(Answer::Said(200, job.clone())), done(job, None));
        let saved =
            json!({"error": "No scheduler", "job_id": "a1", "job_saved": true, "retry_create": false});
        assert_eq!(created(said(424, saved)), done(Value::Null, Some("Hermes says: No scheduler")));
        assert_eq!(created(said(400, json!("Unknown timezone 'X'. Use an IANA key"))), Created::NoZone);
        assert_eq!(created(said(400, json!("Bad"))), Created::Refused("Hermes says: Bad".into()));
        assert!(matches!(created(Answer::Said(200, Value::Null)), Created::Unknown(_)));
        assert!(matches!(created(lost(true)), Created::Unknown(_)));
    }

    #[test]
    fn says_when_a_run_may_have_started() {
        assert_eq!(started(Answer::Said(200, json!({}))), Started::Done);
        let busy = "Job is already running or was claimed by another scheduler";
        assert_eq!(started(said(409, json!(busy))), Started::Busy);
        assert!(matches!(started(said(409, json!("Cron provider does not support"))), Started::Refused(_)));
        let gateway = |reason: &str| started(said(503, json!(format!("gateway_unavailable: {reason}"))));
        assert!(matches!(gateway("control_socket_no_answer"), Started::Unknown(_)));
        assert!(matches!(gateway("absent"), Started::Refused(_)));
        assert!(matches!(started(Answer::Said(504, Value::Null)), Started::Unknown(_)));
        assert!(matches!(started(lost(true)), Started::Unknown(_)));
        assert!(matches!(started(lost(false)), Started::Refused(_)));
    }
}
