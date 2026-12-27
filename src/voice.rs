//! Speech: what the user dictates, and answers that are read aloud. Hermes turns the one into the other, with the
//! service that is set there for the profile. This computer only records and plays.
//!
//! There is one microphone and one voice in the whole app.

pub mod play;
mod program;
pub mod record;
pub mod words;

use crate::{
    api::{Request, Session, escape},
    aside::About,
    chat::ChatView,
    config,
    ids::ProfileId,
    routines::calls::{Answer, send},
};
use gpui::{App, BorrowAppContext, Global, SharedString, WeakEntity};
pub use program::end_all;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use ureq::http::Method;

/// After this long, somebody may well have set up something else.
const OLD: Duration = Duration::from_secs(60);

/// Hermes first gets its own model for speech if it has to, which can take minutes.
const WRITING: Duration = Duration::from_secs(10 * 60);

/// Hermes answers once a whole piece of the text is sound.
const SPEAKING: Duration = Duration::from_secs(3 * 60);

const TOO_OLD: &str = "This Hermes can't do that.";
const ODD: &str = "Hermes gave an answer that this app doesn't understand.";

/// A machine and a profile of it.
type Key = (SharedString, ProfileId);

/// Who turns speech into text, or text into speech.
#[derive(Clone, Debug, PartialEq)]
pub enum Service {
    /// It is on the web.
    Web(SharedString),
    /// The machine of Hermes does it itself, and nothing goes any further.
    Machine,
    /// Hermes only says that there is one.
    Other,
}

/// What Hermes and this computer can do together. What they can't isn't there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offer {
    pub dictates: Option<Service>,
    pub speaks: Option<Service>,
}

struct Known {
    /// Another login may lead to another machine.
    session: Session,
    offer: Offer,
    asked_at: Instant,
    is_asking: bool,
}

#[derive(Default)]
pub struct Voice {
    known: HashMap<Key, Known>,
    /// The chats that have the microphone and the voice, or had them last.
    listener: Option<WeakEntity<ChatView>>,
    speaker: Option<WeakEntity<ChatView>>,
}

impl Global for Voice {}

impl Voice {
    pub fn offer(key: &Key, cx: &App) -> Offer {
        let known = cx.try_global::<Self>().and_then(|it| it.known.get(key));
        known.map(|it| it.offer.clone()).unwrap_or_default()
    }

    /// Asks what a profile can do, unless that is known and not old. What was known stays until there is an answer.
    pub fn load(session: &Session, key: Key, cx: &mut App) {
        let known = cx.try_global::<Self>().and_then(|it| it.known.get(&key));
        let known = known.filter(|it| it.session == *session);
        if known.is_some_and(|it| it.is_asking || it.asked_at.elapsed() < OLD) {
            return;
        }
        let offer = known.map(|it| it.offer.clone()).unwrap_or_default();
        let known = Known { session: session.clone(), offer, asked_at: Instant::now(), is_asking: true };
        cx.default_global::<Self>().known.insert(key.clone(), known);
        let (session, profile) = (session.clone(), key.1.clone());
        let answer = session.aside(About::Speech, move |session| ask(session, &profile));
        cx.spawn(async move |cx| {
            let answer = answer.await.ok().flatten();
            cx.update(|cx| {
                cx.update_global::<Self, _>(|this, _| {
                    let Some(known) = this.known.get_mut(&key).filter(|it| it.session == session) else {
                        return;
                    };
                    known.is_asking = false;
                    if let Some(offer) = answer {
                        known.offer = offer;
                    }
                });
            });
        })
        .detach();
    }

    /// Gives the microphone to a chat, and returns the one that had it.
    pub fn listen(chat: WeakEntity<ChatView>, cx: &mut App) -> Option<WeakEntity<ChatView>> {
        cx.default_global::<Self>().listener.replace(chat)
    }

    /// Gives the voice to a chat, or to none, and returns the one that had it.
    pub fn speak(chat: Option<WeakEntity<ChatView>>, cx: &mut App) -> Option<WeakEntity<ChatView>> {
        std::mem::replace(&mut cx.default_global::<Self>().speaker, chat)
    }
}

impl Service {
    fn named(name: &str) -> Self {
        let name = match name {
            "local" | "kittentts" | "neutts" | "piper" => return Self::Machine,
            "deepinfra" => "DeepInfra",
            "edge" => "Microsoft",
            "elevenlabs" => "ElevenLabs",
            "gemini" => "Google",
            "groq" => "Groq",
            "minimax" => "MiniMax",
            "mistral" => "Mistral",
            "nous" => "Nous",
            "openai" => "OpenAI",
            "xai" => "xAI",
            "" => return Self::Other,
            other => other,
        };
        Self::Web(name.to_owned().into())
    }

    /// Where the sound of the user goes, in a few words and in a sentence.
    pub fn hears(&self) -> (SharedString, SharedString) {
        match self {
            Self::Web(name) => (
                format!("goes to {name}").into(),
                format!("What you say goes over Hermes to {name}, which writes it down.").into(),
            ),
            Self::Machine => (
                "stays with Hermes".into(),
                "What you say goes to the machine of Hermes, which writes it down itself.".into(),
            ),
            Self::Other => (
                "goes to Hermes".into(),
                "What you say goes to Hermes, which has it written down by the service that is set there."
                    .into(),
            ),
        }
    }

    /// The same for a text that is read aloud.
    pub fn reads(&self) -> (SharedString, SharedString) {
        match self {
            Self::Web(name) => (
                format!("by {name}").into(),
                format!("The text goes over Hermes to {name}, which makes the voice.").into(),
            ),
            Self::Machine => ("by Hermes".into(), "The machine of Hermes makes the voice itself.".into()),
            Self::Other => (
                "by Hermes".into(),
                "The text goes from Hermes to the service that is set there, which makes the voice.".into(),
            ),
        }
    }
}

/// What an answer says about one direction.
#[derive(Debug, PartialEq)]
enum Said {
    Yes(Service),
    No,
    /// The answer doesn't say it.
    Unclear,
}

fn request(method: Method, path: &str, profile: &ProfileId, body: Option<Value>) -> Request {
    Request { method, path: format!("{path}?profile={}", escape(profile)), body, patience: None }
}

/// Finds out what a profile can do. It is none if there is no answer, and nothing with a Hermes that is too old.
fn ask(session: &Session, profile: &ProfileId) -> Option<Offer> {
    let (records, plays) = (record::program().is_some(), play::program().is_some());
    if !records && !plays {
        return Some(Offer::default());
    }
    let answer = match send(session, &request(Method::GET, "/api/audio/voice-config", profile, None)) {
        Answer::Said(200, answer) => answer,
        Answer::Said(404 | 405, _) => return Some(Offer::default()),
        Answer::Said(..) | Answer::Lost { .. } => return None,
    };
    // It has the keys of the services in it, so nothing of it is kept but this.
    let (hears, speaks) = (hears(&answer["stt"]), speaks(&answer["tts"]));
    drop(answer);
    let dictates = match hears {
        _ if !records => None,
        Said::Yes(service) => Some(service),
        Said::No => None,
        Said::Unclear => {
            let path = "/api/tools/toolsets/stt/config";
            match send(session, &request(Method::GET, path, profile, None)) {
                Answer::Said(200, answer) => listed(&answer),
                Answer::Said(..) => None,
                Answer::Lost { .. } => return None,
            }
        }
    };
    Some(Offer { dictates, speaks: speaks.filter(|_| plays) })
}

/// The service that a client could ask itself, which this app never does.
fn direct(config: &Value) -> Option<Service> {
    let name = config["provider"].as_str().filter(|_| config["mode"] == "direct")?;
    let address = config["base_url"].as_str().map(config::host);
    // The same kind of service can be somewhere else, such as on the user's own machine.
    match address.filter(|it| name == "openai" && !it.is_empty() && it != "api.openai.com") {
        Some(address) => Some(Service::Web(address.into())),
        None => Some(Service::named(name)),
    }
}

/// Whether the profile can write speech down, from `stt` of `voice-config`. Hermes gives a reason if only it can do it
/// itself, which is what this app wants, and also if nobody can.
fn hears(config: &Value) -> Said {
    if let Some(service) = direct(config) {
        return Said::Yes(service);
    }
    match config["reason"].as_str().unwrap_or_default() {
        "local provider" => Said::Yes(Service::Machine),
        "stt disabled" | "no credentials" | "no deepinfra stt model" => Said::No,
        reason if reason.starts_with("nous managed") => Said::Yes(Service::named("nous")),
        reason if reason.starts_with("openai resolution failed") => Said::No,
        _ => Said::Unclear,
    }
}

/// Whether the profile can read aloud, from `tts` of `voice-config`.
fn speaks(config: &Value) -> Option<Service> {
    if let Some(service) = direct(config) {
        return Some(service);
    }
    if config["available"] != true {
        return None;
    }
    match config["reason"].as_str().unwrap_or_default() {
        "no credentials" | "no deepinfra tts model" => None,
        reason if reason.starts_with("openai resolution failed") => None,
        reason if reason.starts_with("nous managed") => Some(Service::named("nous")),
        // “provider 'edge' has no client wire”
        reason => Some(reason.split('\'').nth(1).map_or(Service::Other, Service::named)),
    }
}

/// The same as `hears`, from the page of Hermes where the service is chosen.
fn listed(answer: &Value) -> Option<Service> {
    match answer["stt_auto_provider"].as_str() {
        Some("disabled" | "none") => return None,
        Some(name) => return Some(Service::named(name)),
        None => {}
    }
    let row = answer["providers"].as_array()?.iter().find(|row| row["is_active"] == true);
    // The user set up a command of their own, which isn't in the list.
    let Some(row) = row else { return Some(Service::Other) };
    let is_managed = row["managed_nous_feature"].is_string();
    let service = Service::named(if is_managed { "nous" } else { row["stt_provider"].as_str()? });
    // Hermes gets its own model when it needs it.
    (row["status"] == "ready" || service == Service::Machine).then_some(service)
}

/// Why something didn't work. If it `may_have_cost`, a service may have done it anyway.
#[derive(Debug, PartialEq)]
pub struct Failure {
    pub why: String,
    pub may_have_cost: bool,
}

fn read(answer: Answer, field: &str) -> Result<String, Failure> {
    let sure = |why: String| Err(Failure { why, may_have_cost: false });
    match answer {
        Answer::Said(200..300, answer) => match answer[field].as_str() {
            Some(text) => Ok(text.to_owned()),
            None => Err(Failure { why: ODD.into(), may_have_cost: true }),
        },
        Answer::Said(404 | 405, _) => sure(TOO_OLD.into()),
        Answer::Said(status, answer) => {
            let detail = answer["detail"].as_str().map(str::trim).filter(|it| !it.is_empty());
            let why = detail.map_or_else(|| format!("Hermes failed with the error {status}."), str::to_owned);
            // Hermes says 400 for all that goes wrong with the service, also after that got the sound. Only if the service
            // itself refused, it surely did nothing.
            let is_refused = why.contains("(HTTP 4") || status != 400 && status < 500;
            Err(Failure { why, may_have_cost: !is_refused })
        }
        Answer::Lost { may_have_arrived, why } => Err(Failure { why, may_have_cost: may_have_arrived }),
    }
}

/// Has a recording written down, which blocks. The text is empty if there are no words in it. This can cost money.
pub fn write_down(session: &Session, profile: &ProfileId, take: &record::Take) -> Result<String, Failure> {
    let body = json!({"data_url": take.data_url(), "mime_type": "audio/wav"});
    let request = request(Method::POST, "/api/audio/transcribe", profile, Some(body));
    let text = read(send(session, &Request { patience: Some(WRITING), ..request }), "transcript")?;
    Ok(text.trim().to_owned())
}

/// Has a text made into sound, which blocks, and returns it as a data URL. This can cost money.
pub fn say(session: &Session, profile: &ProfileId, text: &str) -> Result<String, Failure> {
    let request = request(Method::POST, "/api/audio/speak", profile, Some(json!({"text": text})));
    read(send(session, &Request { patience: Some(SPEAKING), ..request }), "data_url")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn web(name: &str) -> Service {
        Service::Web(name.to_owned().into())
    }

    fn relay(reason: &str) -> Value {
        json!({"mode": "relay", "reason": reason, "available": true})
    }

    #[test]
    fn says_who_writes_it_down() {
        let direct =
            |provider, url| json!({"mode": "direct", "provider": provider, "base_url": url, "api_key": "k"});
        assert_eq!(hears(&direct("groq", "https://api.groq.com/openai/v1")), Said::Yes(web("Groq")));
        assert_eq!(hears(&direct("openai", "https://api.openai.com/v1")), Said::Yes(web("OpenAI")));
        assert_eq!(hears(&direct("openai", "https://speech.example/v1")), Said::Yes(web("speech.example")));
        assert_eq!(hears(&relay("local provider")), Said::Yes(Service::Machine));
        assert_eq!(hears(&relay("nous managed gateway (server-side)")), Said::Yes(web("Nous")));
        for reason in ["stt disabled", "no credentials", "openai resolution failed: no key"] {
            assert_eq!(hears(&relay(reason)), Said::No, "{reason}");
        }
        for reason in ["command/plugin provider", "voice.client_direct disabled", "resolution error"] {
            assert_eq!(hears(&relay(reason)), Said::Unclear, "{reason}");
        }
    }

    #[test]
    fn says_who_reads_aloud() {
        assert_eq!(speaks(&relay("provider 'edge' has no client wire")), Some(web("Microsoft")));
        assert_eq!(speaks(&relay("provider 'piper' has no client wire")), Some(Service::Machine));
        assert_eq!(speaks(&relay("command/plugin provider")), Some(Service::Other));
        assert_eq!(speaks(&relay("no credentials")), None);
        let edge = "provider 'edge' has no client wire";
        assert_eq!(speaks(&json!({"mode": "relay", "reason": edge, "available": false})), None);
        assert_eq!(speaks(&json!({"mode": "relay", "reason": edge})), None, "Hermes couldn't find it out");
        assert_eq!(speaks(&Value::Null), None);
    }

    #[test]
    fn the_list_says_it_where_the_other_answer_does_not() {
        let auto = |name: &str| json!({"stt_auto_provider": name, "providers": []});
        assert_eq!(listed(&auto("none")), None);
        assert_eq!(listed(&auto("disabled")), None);
        assert_eq!(listed(&auto("local")), Some(Service::Machine));
        assert_eq!(listed(&auto("nous")), Some(web("Nous")));
        let row = |provider: &str, status: &str| {
            let other = json!({"stt_provider": "groq", "is_active": false, "status": "ready"});
            let row = json!({"stt_provider": provider, "is_active": true, "status": status});
            json!({"stt_auto_provider": null, "providers": [other, row]})
        };
        assert_eq!(listed(&row("gemini", "ready")), Some(web("Google")));
        assert_eq!(listed(&row("gemini", "needs_keys")), None);
        assert_eq!(listed(&row("local", "needs_setup")), Some(Service::Machine));
        assert_eq!(listed(&json!({"stt_auto_provider": null, "providers": []})), Some(Service::Other));
        assert_eq!(listed(&Value::Null), None);
    }

    #[test]
    fn says_why_it_did_not_work() {
        let said = |status, answer| read(Answer::Said(status, answer), "transcript");
        assert_eq!(said(200, json!({"transcript": ""})), Ok(String::new()), "no words were heard");
        let failure = |why: &str, may_have_cost| Err(Failure { why: why.into(), may_have_cost });
        let refused = "Groq STT error (HTTP 401): Invalid API Key";
        assert_eq!(said(400, json!({"detail": refused})), failure(refused, false));
        let timeout = "Connection error: Request timed out.";
        assert_eq!(said(400, json!({"detail": timeout})), failure(timeout, true));
        assert_eq!(said(413, json!({"detail": "Too large"})), failure("Too large", false));
        assert_eq!(said(404, json!({"detail": "Not Found"})), failure(TOO_OLD, false));
        assert_eq!(said(502, Value::Null), failure("Hermes failed with the error 502.", true));
        assert_eq!(said(200, json!({})), failure(ODD, true));
        let lost = Answer::Lost { may_have_arrived: true, why: "Gone.".into() };
        assert_eq!(read(lost, "transcript"), failure("Gone.", true));
    }
}
