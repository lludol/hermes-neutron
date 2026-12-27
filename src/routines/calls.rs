//! What the app asks Hermes about routines, and what the answers mean.

use crate::{
    api::{Request, Session, escape},
    ids::{ChatId, ProfileId, RoutineId},
    routines::RoutineKey,
    transcript::one_line,
};
use serde_json::{Value, json};
use std::{io::ErrorKind, time::Duration};
use ureq::{Timeout, http::Method};

/// What Hermes says about a routine that isn't there.
const GONE: &str = "Job not found";

/// Hermes may first have to ask providers or load its plugins.
const CHOICES_PATIENCE: Duration = Duration::from_secs(60);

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

/// Sends a change of a routine, which blocks, if the profile still has it. Hermes takes the profile only for a hint,
/// and would do it to a routine of another profile that has the same id. `refuse` looks at the routine as it is now,
/// and can say why not to go on. The change goes out once at most.
pub fn change(
    session: &Session,
    key: &RoutineKey,
    request: &Request,
    refuse: impl FnOnce(&Value) -> Option<String>,
) -> Answer {
    let job = match find(send(session, &list(&key.profile)), &key.id) {
        Ok(job) => job,
        Err(answer) => return answer,
    };
    match refuse(&job) {
        Some(why) => Answer::Lost { may_have_arrived: false, why },
        None => check_profile(send(session, request), &key.profile),
    }
}

/// Finds a routine in the list of its profile. Otherwise there is the answer for what should be done with it, which
/// didn't go out.
fn find(answer: Answer, id: &str) -> Result<Value, Answer> {
    let unsent = |why| Err(Answer::Lost { may_have_arrived: false, why });
    match listed(answer) {
        Listed::Jobs(jobs) => {
            let job = jobs.into_iter().find(|job| job["id"] == *id);
            job.ok_or_else(|| Answer::Said(404, json!({"detail": GONE})))
        }
        Listed::NotServed | Listed::Unknown => unsent("Hermes has no routines for this profile now.".into()),
        Listed::Refused { why, .. } | Listed::Lost(why) => unsent(why),
    }
}

/// The routine can go in the moment after it was found, and then Hermes takes another one.
fn check_profile(answer: Answer, profile: &ProfileId) -> Answer {
    let other = match &answer {
        Answer::Said(200..300, job) => job["profile"].as_str().filter(|it| !it.eq_ignore_ascii_case(profile)),
        _ => None,
    };
    let Some(other) = other else { return answer };
    let why =
        format!("Hermes doesn't have it any more, and did this to the one with the same id in “{other}”.");
    Answer::Lost { may_have_arrived: false, why }
}

fn request(method: Method, path: &str, profile: &ProfileId, body: Option<Value>) -> Request {
    let mark = if path.contains('?') { '&' } else { '?' };
    let path = format!("/api/cron{path}{mark}profile={}", escape(profile));
    Request { method, path, body, patience: None }
}

pub fn list(profile: &ProfileId) -> Request {
    request(Method::GET, "/jobs", profile, None)
}

pub fn runs(key: &RoutineKey, limit: usize) -> Request {
    request(Method::GET, &format!("/jobs/{}/runs?limit={limit}", escape(&key.id)), &key.profile, None)
}

pub fn targets(profile: &ProfileId) -> Request {
    request(Method::GET, "/delivery-targets", profile, None)
}

/// The templates for a new routine, which Hermes calls blueprints.
pub fn templates(profile: &ProfileId) -> Request {
    Request { patience: Some(CHOICES_PATIENCE), ..request(Method::GET, "/blueprints", profile, None) }
}

/// The skills of a profile, also those that are turned off.
pub fn skills(profile: &ProfileId) -> Request {
    let path = format!("/api/skills?profile={}", escape(profile));
    Request { method: Method::GET, path, body: None, patience: Some(CHOICES_PATIENCE) }
}

pub fn create(profile: &ProfileId, body: Value) -> Request {
    request(Method::POST, "/jobs", profile, Some(body))
}

pub fn update(key: &RoutineKey, changes: Value) -> Request {
    let body = json!({"updates": changes});
    request(Method::PUT, &format!("/jobs/{}", escape(&key.id)), &key.profile, Some(body))
}

pub fn delete(key: &RoutineKey) -> Request {
    request(Method::DELETE, &format!("/jobs/{}", escape(&key.id)), &key.profile, None)
}

/// Deletes what Hermes has just made in this chat, and lets Hermes know it there with the next message. An older one
/// only deletes it.
pub fn undo(key: &RoutineKey, chat: &ChatId) -> Request {
    let request = delete(key);
    Request { path: format!("{}&undo_session={}", request.path, escape(chat)), ..request }
}

fn act(key: &RoutineKey, what: &str) -> Request {
    request(Method::POST, &format!("/jobs/{}/{what}", escape(&key.id)), &key.profile, None)
}

pub fn switch(key: &RoutineKey, is_paused: bool) -> Request {
    act(key, if is_paused { "pause" } else { "resume" })
}

/// Stops the run that goes on, and leaves the schedule as it is.
pub fn cancel(key: &RoutineKey) -> Request {
    act(key, "cancel")
}

/// Starts a run now. Its answer can take as long as the run does.
pub fn start(key: &RoutineKey) -> Request {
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

/// Something that the user can choose from.
#[derive(Debug, PartialEq)]
pub enum Offered<T> {
    Here(T),
    /// This Hermes has no such thing, or not for this login.
    NotServed,
    Failed(String),
}

/// Takes what can be chosen out of an answer. `read` finds nothing in one of another kind.
pub fn offered<T>(answer: Answer, read: impl FnOnce(&Value) -> Option<T>) -> Offered<T> {
    match answer {
        // An older Hermes answers with its web page.
        Answer::Said(200, answer) => read(&answer).map_or(Offered::NotServed, Offered::Here),
        Answer::Said(201..300 | 403 | 405, _) => Offered::NotServed,
        Answer::Said(404, it) if !detail(&it).is_some_and(|it| it.contains("rofile")) => Offered::NotServed,
        Answer::Said(status, answer) => Offered::Failed(refusal(status, &answer)),
        Answer::Lost { why, .. } => Offered::Failed(why),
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
        (404, Some(detail)) if detail == GONE => "Hermes doesn't have it any more.".into(),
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
        Answer::Said(404, answer) if detail(&answer).as_deref() == Some(GONE) => Changed::Gone,
        Answer::Said(status, answer) => Changed::Refused(refusal(status, &answer)),
        Answer::Lost { may_have_arrived: true, why } => Changed::Unknown(why),
        Answer::Lost { may_have_arrived: false, why } => Changed::Refused(why),
    }
}

/// How it went to make a routine.
#[derive(Debug, PartialEq)]
pub enum Created {
    Done {
        id: RoutineId,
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
    let id = |id: &Value| id.as_str().filter(|id| !id.is_empty()).map(RoutineId::new);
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
    Gone,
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
        Changed::Gone => Started::Gone,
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
        let key = RoutineKey { machine: "m".into(), profile: "my work".into(), id: "a/1".into() };
        assert_eq!(list(&"work".into()).path, "/api/cron/jobs?profile=work");
        assert_eq!(runs(&key, 20).path, "/api/cron/jobs/a%2F1/runs?limit=20&profile=my%20work");
        assert_eq!(switch(&key, true).path, "/api/cron/jobs/a%2F1/pause?profile=my%20work");
        assert_eq!(start(&key).path, "/api/cron/jobs/a%2F1/trigger?profile=my%20work");
        assert_eq!(cancel(&key).path, "/api/cron/jobs/a%2F1/cancel?profile=my%20work");
        let undo = undo(&key, &"c&1".into());
        assert_eq!(undo.path, "/api/cron/jobs/a%2F1?profile=my%20work&undo_session=c%261");
        assert!(start(&key).patience.is_some() && list(&"work".into()).patience.is_none());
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
    fn offers_only_what_hermes_has() {
        let read = |answer: &Value| answer.as_array().map(Vec::len);
        assert_eq!(offered(Answer::Said(200, json!([1, 2])), read), Offered::Here(2));
        for answer in [
            Answer::Said(200, Value::Null),
            said(404, json!("Not Found")),
            said(403, json!("no")),
            said(405, json!("")),
        ] {
            assert_eq!(offered(answer, read), Offered::NotServed);
        }
        for answer in [said(500, json!("Busy")), said(404, json!("Profile 'x' does not exist.")), lost(true)]
        {
            assert!(matches!(offered(answer, read), Offered::Failed(_)));
        }
        assert_eq!(templates(&"my work".into()).path, "/api/cron/blueprints?profile=my%20work");
        assert_eq!(skills(&"my work".into()).path, "/api/skills?profile=my%20work");
    }

    #[test]
    fn changes_only_what_the_profile_has() {
        let jobs = Answer::Said(200, json!([{"id": "a"}, {"id": "b", "name": "c"}]));
        assert_eq!(find(jobs, "b"), Ok(json!({"id": "b", "name": "c"})));
        // Hermes would take a name for an id, and look into the other profiles.
        for id in ["c", "d"] {
            let answer = find(Answer::Said(200, json!([{"id": "b", "name": "c"}])), id).unwrap_err();
            assert_eq!(changed(answer), Changed::Gone);
        }
        // Without the list, nothing went out, so nothing can have started.
        for answer in [lost(true), Answer::Said(504, Value::Null), said(404, json!("Not Found"))] {
            assert!(matches!(started(find(answer, "b").unwrap_err()), Started::Refused(_)));
        }

        let of = |profile: &str| Answer::Said(200, json!({"id": "b", "profile": profile}));
        assert_eq!(check_profile(of("work"), &"work".into()), of("work"));
        assert_eq!(
            check_profile(Answer::Said(200, json!({"ok": true})), &"work".into()),
            Answer::Said(200, json!({"ok": true}))
        );
        let Changed::Refused(why) = changed(check_profile(of("default"), &"work".into())) else { panic!() };
        assert!(why.contains("“default”"));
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
        assert_eq!(started(said(404, json!(GONE))), Started::Gone);
        assert!(matches!(started(said(409, json!("Cron provider does not support"))), Started::Refused(_)));
        let gateway = |reason: &str| started(said(503, json!(format!("gateway_unavailable: {reason}"))));
        assert!(matches!(gateway("control_socket_no_answer"), Started::Unknown(_)));
        assert!(matches!(gateway("absent"), Started::Refused(_)));
        assert!(matches!(started(Answer::Said(504, Value::Null)), Started::Unknown(_)));
        assert!(matches!(started(lost(true)), Started::Unknown(_)));
        assert!(matches!(started(lost(false)), Started::Refused(_)));
    }
}
