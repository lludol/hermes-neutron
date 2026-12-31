//! Speech: what the user dictates, and answers that are read aloud. Hermes turns the one into the other, with the
//! service that is set there for the profile. This computer only records and plays.
//!
//! There is one microphone and one voice in the whole app. A chat and a group have both in the same way: what they do
//! differently is in `Speaks`, and all else in `dictate` and `aloud`.

mod aloud;
pub mod dictate;
pub mod play;
mod program;
pub mod record;
pub mod words;

use crate::{
    api::{Request, Session, escape},
    aside::About,
    config,
    ids::ProfileId,
    routines::calls::{Answer, send},
};
pub use aloud::{ReadsAloud, Speech};
pub use dictate::{Dictates, Meant, insert};
use gpui::{App, BorrowAppContext, Context, EntityId, Global, SharedString, Window};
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
pub type Key = (SharedString, ProfileId);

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
    /// Who has the microphone and the voice, or had them last.
    listener: Option<Holder>,
    speaker: Option<Holder>,
}

impl Global for Voice {}

/// A chat or a group that has the microphone or the voice.
struct Holder {
    id: EntityId,
    /// Takes both away from it. What was said to it stays there.
    quiet: Box<dyn Fn(&mut App)>,
}

impl Holder {
    fn of<T: Speaks>(cx: &Context<T>) -> Self {
        let this = cx.weak_entity();
        let quiet = move |cx: &mut App| _ = this.update(cx, |this, cx| this.fall_silent(cx));
        Self { id: cx.entity_id(), quiet: Box::new(quiet) }
    }
}

/// A chat or a group that the user can speak to, and that can read an answer aloud.
pub trait Speaks: Sized + 'static {
    /// Says why the microphone went off when this wasn't in view any more.
    const UNSEEN: &'static str = "Stopped, as this chat wasn't in view";

    fn speech(&self) -> &Speech;
    fn speech_mut(&mut self) -> &mut Speech;
    /// The machine and the profile that write down and read aloud here.
    fn voice_key(&self) -> Key;
    /// The login at this machine while it is connected.
    fn voice_session(&self) -> Option<&Session>;
    /// The name of this machine, if “Hermes” alone could be another one.
    fn voice_machine(&self, _: &App) -> Option<SharedString> {
        None
    }
    /// Whether the microphone can go on.
    fn can_listen(&self, _: &App) -> bool {
        self.voice_session().is_some()
    }
    /// The text of the answer in this entry.
    fn answer_in(&self, entry: u64) -> Option<&str>;
    /// Whether this answer is still being written.
    fn is_unfinished(&self, _: u64) -> bool {
        false
    }
    /// What the text in the message box is for now.
    fn box_is_for(&self) -> Meant {
        Meant::Message
    }
    /// Whether the cursor is in the field for questions on the side.
    fn is_typing_aside(&self, _: &Window, _: &App) -> bool {
        false
    }
    /// Puts the cursor into the message box, or into the field for questions on the side.
    fn focus_field(&mut self, is_aside: bool, window: &mut Window, cx: &mut Context<Self>);
    /// Whether the field for these words can take them now.
    fn has_place_for(&self, meant: &Meant) -> bool;
    fn place_words(&mut self, meant: &Meant, words: &str, window: &mut Window, cx: &mut Context<Self>);
    /// The buttons below the answers came or went, which take space.
    fn answers_changed(&mut self, cx: &mut Context<Self>);
    /// Somebody else has the microphone or the voice now, which the tab shows too.
    fn voice_changed(&mut self, cx: &mut Context<Self>);
}

/// Takes the microphone and the voice away from everybody, for the sound of a file in this view. `quiet` ends it.
pub fn take_for_sound<T: 'static>(quiet: fn(&mut T, &mut Context<T>), cx: &mut Context<T>) {
    let this = cx.weak_entity();
    let quiet = move |cx: &mut App| _ = this.update(cx, quiet);
    let holder = Holder { id: cx.entity_id(), quiet: Box::new(quiet) };
    for other in cx.default_global::<Voice>().give_to_sound(holder) {
        (other.quiet)(cx);
    }
}

impl Voice {
    /// The one who holds the sound of a file is the speaker, and nobody listens. Returns who has to fall silent.
    fn give_to_sound(&mut self, holder: Holder) -> impl Iterator<Item = Holder> + use<> {
        let id = holder.id;
        let others = [self.listener.take(), self.speaker.replace(holder)];
        others.into_iter().flatten().filter(move |other| other.id != id)
    }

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

    /// Gives the microphone to somebody, and returns who had it.
    fn listen(holder: Holder, cx: &mut App) -> Option<Holder> {
        cx.default_global::<Self>().listener.replace(holder)
    }

    /// Gives the voice to somebody, or to nobody, and returns who had it.
    fn speak(holder: Option<Holder>, cx: &mut App) -> Option<Holder> {
        std::mem::replace(&mut cx.default_global::<Self>().speaker, holder)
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

    /// Where the sound of the user goes, in a few words and in a sentence. They name the `machine`, if there is a name.
    pub fn hears(&self, machine: Option<&SharedString>) -> (SharedString, SharedString) {
        let hermes = machine.map_or("Hermes", |name| name);
        let (short, whole) = match self {
            Self::Web(name) => (
                machine.map_or_else(|| format!("goes to {name}"), |it| format!("goes over {it} to {name}")),
                format!("What you say goes over {hermes} to {name}, which writes it down."),
            ),
            Self::Machine => {
                let machine = machine.map_or("the machine of Hermes", |name| name);
                let whole = format!("What you say goes to {machine}, which writes it down itself.");
                (format!("stays with {hermes}"), whole)
            }
            Self::Other => (
                format!("goes to {hermes}"),
                format!(
                    "What you say goes to {hermes}, which has it written down by the service that is set there."
                ),
            ),
        };
        (short.into(), whole.into())
    }

    /// The same for a text that is read aloud.
    pub fn reads(&self, machine: Option<&SharedString>) -> (SharedString, SharedString) {
        let hermes = machine.map_or("Hermes", |name| name);
        let (short, whole) = match self {
            Self::Web(name) => (
                machine.map_or_else(|| format!("by {name}"), |it| format!("by {name} over {it}")),
                format!("The text goes over {hermes} to {name}, which makes the voice."),
            ),
            Self::Machine => {
                let machine = machine.map_or("The machine of Hermes", |name| name);
                (format!("by {hermes}"), format!("{machine} makes the voice itself."))
            }
            Self::Other => (
                format!("by {hermes}"),
                format!(
                    "The text goes from {hermes} to the service that is set there, which makes the voice."
                ),
            ),
        };
        (short.into(), whole.into())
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

    #[test]
    fn a_sound_takes_the_microphone_and_the_voice_from_the_others() {
        let id = |number: u64| EntityId::from(1 << 32 | number);
        let holder = |number| Holder { id: id(number), quiet: Box::new(|_| {}) };
        let mut voice = Voice { listener: Some(holder(1)), speaker: Some(holder(2)), ..Default::default() };
        let mut take = |number| voice.give_to_sound(holder(number)).map(|it| it.id).collect::<Vec<_>>();
        assert_eq!(take(3), [id(1), id(2)], "one that dictates and one that reads aloud");
        assert_eq!(take(3), [], "the same view goes on itself");
        assert_eq!(take(4), [id(3)], "another sound");
        assert!(voice.listener.is_none());
    }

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
    fn a_group_says_which_machine_gets_it() {
        let home = SharedString::from("Home");
        let short = |service: Service, machine: Option<&SharedString>| {
            [service.hears(machine).0, service.reads(machine).0].map(String::from)
        };
        assert_eq!(short(web("Groq"), None), ["goes to Groq", "by Groq"]);
        assert_eq!(short(web("Groq"), Some(&home)), ["goes over Home to Groq", "by Groq over Home"]);
        assert_eq!(short(Service::Machine, None), ["stays with Hermes", "by Hermes"]);
        assert_eq!(short(Service::Other, Some(&home)), ["goes to Home", "by Home"]);
        for service in [web("Groq"), Service::Machine, Service::Other] {
            for (short, whole) in [service.hears(Some(&home)), service.reads(Some(&home))] {
                assert!(short.contains("Home") && whole.contains("Home") && !whole.contains("Hermes"));
            }
        }
        let itself = Service::Machine.hears(None).1;
        assert_eq!(&*itself, "What you say goes to the machine of Hermes, which writes it down itself.");
        assert_eq!(&*Service::Machine.reads(None).1, "The machine of Hermes makes the voice itself.");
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
