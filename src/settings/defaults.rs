//! The default model of each profile, which new chats use. It is chosen in the settings.
//!
//! It lives as long as the window, so that a change goes on if the settings are closed.

use super::{card, section};
use crate::{
    api::{Request, Session, escape},
    ask,
    ids::ProfileId,
    models::{Catalog, Choice, ModelPicker, Picked},
    routines::calls::{Answer, refusal, send},
    theme::{Theme, beside_text, loader, profile_dot, profile_hue, title_tooltip},
};
use gpui::{
    Anchor, AnyElement, AnyWindowHandle, Context, Div, Entity, EventEmitter, SharedString, Task, Window, div,
    prelude::*, rems,
};
use gpui_kit::component::{Disableable, Icon, IconName, Sizable, button::Button, popover::Popover};
use serde_json::json;
use std::{collections::HashMap, sync::Arc, time::Duration};
use ureq::http::Method;

/// Hermes may first have to fetch the lists of models.
const READ_PATIENCE: Duration = Duration::from_secs(60);
/// Before it saves, it also asks the provider about the model.
const SAVE_PATIENCE: Duration = Duration::from_secs(120);

const ABOUT: &str = "For new chats. Open chats keep their model. Routines and group agents with no model \
    of their own use this one too.";
/// How many letters of a name the title of a question shows.
const MAX_NAME: usize = 40;
const CANT: &str = "This Hermes can't change it.";

/// A machine with the profiles that are shown.
#[derive(PartialEq)]
pub struct Source {
    pub machine: SharedString,
    pub name: SharedString,
    /// Missing while the machine isn't connected.
    pub session: Option<Session>,
    pub profiles: Vec<ProfileId>,
}

pub enum DefaultsEvent {
    /// Hermes said what new chats of a profile use.
    Read { machine: SharedString, profile: ProfileId, catalog: Arc<Catalog> },
}

/// A machine and a profile of it.
type Key = (SharedString, ProfileId);

#[derive(Default, PartialEq)]
enum State {
    #[default]
    Unread,
    Reading,
    Done,
    Saving,
}

#[derive(Default)]
struct Profile {
    state: State,
    /// What Hermes said last.
    catalog: Option<Arc<Catalog>>,
    error: Option<SharedString>,
    /// This Hermes can't do it, or this login may not, so nothing is offered.
    is_hidden: bool,
    /// A change was refused for good.
    is_fixed: bool,
    task: Option<Task<()>>,
}

pub struct Defaults {
    window: AnyWindowHandle,
    sources: Vec<Source>,
    profiles: HashMap<Key, Profile>,
    picker: Option<(Key, Entity<ModelPicker>)>,
}

impl EventEmitter<DefaultsEvent> for Defaults {}

impl Defaults {
    pub fn new(window: &Window) -> Self {
        Self { window: window.window_handle(), sources: Vec::new(), profiles: HashMap::new(), picker: None }
    }

    /// Forgets what was read, so that it is read again. A change that is on its way stays.
    pub fn reset(&mut self) {
        self.picker = None;
        self.sources.clear();
        self.profiles.retain(|_, profile| profile.state == State::Saving);
    }

    /// Takes over which profiles there are, and reads those that weren't read yet.
    pub fn set_sources(&mut self, sources: Vec<Source>, cx: &mut Context<Self>) {
        // The list changes often, and mostly not in what matters here.
        if self.sources == sources {
            return;
        }
        self.sources = sources;
        let mut unread = Vec::new();
        for source in &self.sources {
            for name in &source.profiles {
                let key = (source.machine.clone(), name.clone());
                let profile = self.profiles.entry(key.clone()).or_default();
                match source.session {
                    // The next connection reads it again.
                    None if profile.state != State::Saving => *profile = Profile::default(),
                    Some(_) if profile.state == State::Unread => unread.push(key),
                    _ => {}
                }
            }
        }
        unread.into_iter().for_each(|key| self.read(key, cx));
        cx.notify();
    }

    fn session(&self, machine: &SharedString) -> Option<Session> {
        self.sources.iter().find(|it| it.machine == *machine)?.session.clone()
    }

    fn read(&mut self, key: Key, cx: &mut Context<Self>) {
        let Some(session) = self.session(&key.0) else { return };
        let Some(profile) = self.profiles.get_mut(&key).filter(|it| it.state != State::Saving) else {
            return;
        };
        profile.state = State::Reading;
        profile.error = None;
        let request = options(&key.1);
        let reading = cx.background_spawn(async move { read(send(&session, &request)) });
        profile.task = Some(cx.spawn(async move |this, cx| {
            let answer = reading.await;
            this.update(cx, |this, cx| this.take(key, answer, cx)).ok();
        }));
        cx.notify();
    }

    /// Takes what was read without a change before it.
    fn take(&mut self, key: Key, answer: Read, cx: &mut Context<Self>) {
        let picker = self.picker.as_ref().filter(|(open, _)| *open == key).map(|(_, picker)| picker.clone());
        let Some(profile) = self.profiles.get_mut(&key) else { return };
        profile.state = State::Done;
        match answer {
            Read::Models(catalog) => {
                if let Some(picker) = picker {
                    picker.update(cx, |picker, cx| picker.set_catalog(Ok(catalog.clone()), cx));
                }
                self.show(key, catalog, cx);
            }
            Read::NotOffered => {
                profile.is_hidden = true;
                self.picker.take_if(|(open, _)| *open == key);
            }
            Read::Failed(why) => {
                let why = SharedString::from(format!("Can't read the models. {why}"));
                match picker {
                    // What the row shows was read just now.
                    Some(picker) if profile.catalog.is_some() => {
                        picker.update(cx, |picker, cx| picker.set_catalog(Err(why), cx));
                    }
                    _ => (profile.catalog, profile.error) = (None, Some(why)),
                }
            }
        }
        cx.notify();
    }

    fn show(&mut self, key: Key, catalog: Arc<Catalog>, cx: &mut Context<Self>) {
        let Some(profile) = self.profiles.get_mut(&key) else { return };
        profile.catalog = Some(catalog.clone());
        let (machine, profile) = key;
        cx.emit(DefaultsEvent::Read { machine, profile, catalog });
    }

    fn open_picker(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        let catalog = self.profiles.get(&key).and_then(|it| it.catalog.clone());
        let current = catalog.as_ref().and_then(|it| it.for_new_chats().cloned());
        let picker = cx.new(|cx| ModelPicker::new(catalog, current, window, cx));
        let picked = key.clone();
        cx.subscribe(&picker, move |this, _, Picked(choice), cx| {
            this.picker = None;
            this.pick(picked.clone(), choice.clone(), cx);
            cx.notify();
        })
        .detach();
        self.picker = Some((key.clone(), picker));
        // The models may have changed since they were read.
        self.read(key, cx);
    }

    fn pick(&mut self, key: Key, choice: Choice, cx: &mut Context<Self>) {
        let catalog = self.profiles.get(&key).and_then(|it| it.catalog.as_ref());
        if catalog.and_then(|it| it.for_new_chats()) != Some(&choice) {
            self.save(key, choice, false, cx);
        }
    }

    /// Changes the default. `is_confirmed` is only true after the user agreed to what Hermes asked.
    fn save(&mut self, key: Key, choice: Choice, is_confirmed: bool, cx: &mut Context<Self>) {
        let Some(session) = self.session(&key.0) else { return };
        let Some(profile) = self.profiles.get_mut(&key).filter(|it| it.state != State::Saving) else {
            return;
        };
        profile.state = State::Saving;
        profile.error = None;
        let before = profile.catalog.as_ref().and_then(|it| it.for_new_chats().cloned());
        let (change, reread) = (set(&key.1, &choice, is_confirmed), options(&key.1));
        let saving = cx.background_spawn(async move {
            let written = written(send(&session, &change));
            // Only Hermes knows what it has now.
            let is_unclear = matches!(written, Written::Done | Written::Lost(_));
            let now = is_unclear.then(|| read(send(&session, &reread)));
            (written, now)
        });
        profile.task = Some(cx.spawn(async move |this, cx| {
            let (written, now) = saving.await;
            this.update(cx, |this, cx| this.saved(key, choice, before, written, now, cx)).ok();
        }));
        cx.notify();
    }

    fn saved(
        &mut self,
        key: Key,
        choice: Choice,
        before: Option<Choice>,
        written: Written,
        now: Option<Read>,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.profiles.get_mut(&key) else { return };
        profile.state = State::Done;
        cx.notify();
        let catalog = match now {
            Some(Read::Models(catalog)) => Some(catalog),
            Some(Read::NotOffered) | Some(Read::Failed(_)) => {
                profile.catalog = None;
                None
            }
            None => None,
        };
        let is_old = catalog.as_ref().is_some_and(|it| it.for_new_chats() == before.as_ref());
        match written {
            Written::Done if catalog.is_none() => {
                profile.error = Some("Hermes took it, but can't be read now.".into());
            }
            Written::Done => {}
            Written::Lost(why) => {
                let end = match (&catalog, is_old) {
                    (None, _) => Some("It isn't known whether the model changed."),
                    (Some(_), true) => Some("Hermes still has the old model."),
                    // It arrived after all.
                    (Some(_), false) => None,
                };
                profile.error = end.map(|end| format!("{} {end}", sentence(why)).into());
            }
            Written::Refused { why, is_for_good } => {
                profile.error = Some(why.into());
                profile.is_fixed = is_for_good;
            }
            Written::Confirm(text) => self.confirm(key.clone(), choice, text, cx),
        }
        if let Some(catalog) = catalog {
            self.show(key, catalog, cx);
        }
    }

    /// Asks what Hermes wants to know before it uses a model. Without a yes, nothing more is sent.
    fn confirm(&self, key: Key, choice: Choice, text: String, cx: &mut Context<Self>) {
        let source = self.sources.iter().find(|it| it.machine == key.0);
        let machine = source.filter(|_| self.sources.len() > 1).map(|it| it.name.as_ref());
        let (title, text) = question(&key.1, machine, &choice.model, &text);
        let this = cx.weak_entity();
        let act = move |cx: &mut gpui::App| {
            this.update(cx, |this, cx| this.save(key.clone(), choice.clone(), true, cx)).ok();
        };
        let window = self.window;
        cx.defer(move |cx| {
            window.update(cx, |_, window, cx| ask::confirm(title, text, "Use it", window, cx, act)).ok();
        });
    }

    fn row(&self, key: Key, source: &Source, theme: Theme, cx: &mut Context<Self>) -> Div {
        let profile = self.profiles.get(&key);
        let name = div()
            .id(SharedString::from(format!("default-name-{}-{}", key.0, key.1)))
            .flex_1()
            .min_w(rems(8.))
            .flex()
            .items_center()
            .gap_2()
            .child(beside_text().child(profile_dot(theme.tag(profile_hue(&key.1)))))
            .child(div().min_w_0().truncate().child(key.1.text()))
            .tooltip(title_tooltip(key.1.text()));
        let control = self.control(key, source, profile, theme, cx);
        let line = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_4()
            .gap_y_2()
            .child(name)
            .child(div().min_w_0().max_w_full().min_h(rems(1.5)).flex().items_center().child(control));
        let error = profile.and_then(|it| it.error.clone());
        let error = error.map(|error| div().text_xs().text_color(theme.error).child(error));
        div().flex().flex_col().gap_1().child(line).children(error)
    }

    fn control(
        &self,
        key: Key,
        source: &Source,
        profile: Option<&Profile>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let note = |text: &'static str| div().text_xs().text_color(theme.muted).child(text);
        let id = |what: &str| SharedString::from(format!("{what}-{}-{}", key.0, key.1));
        let is_saving = profile.is_some_and(|it| it.state == State::Saving);
        if is_saving {
            let content = div().flex().items_center().gap_2().text_xs();
            let content = content.child(loader(12., theme.accent)).child("Saving…");
            return Button::new(id("default"))
                .outline()
                .small()
                .disabled(true)
                .child(content)
                .into_any_element();
        }
        if source.session.is_none() {
            return note("Not connected").into_any_element();
        }
        let Some((profile, catalog)) = profile.and_then(|it| Some((it, it.catalog.as_ref()?))) else {
            return match profile.is_some_and(|it| it.error.is_some()) {
                true => Button::new(id("default-again"))
                    .outline()
                    .small()
                    .label("Try again")
                    .on_click(cx.listener(move |this, _, _, cx| this.read(key.clone(), cx)))
                    .into_any_element(),
                false => loader(12., theme.muted).into_any_element(),
            };
        };
        let mut tooltip = None;
        let label = match catalog.for_new_chats() {
            Some(choice) => {
                let provider = catalog.provider_name(&choice.provider);
                tooltip = Some(format!("{} {provider}", choice.model).trim().to_owned());
                // Where there is little space, the model is what matters.
                let provider = (!provider.is_empty()).then(|| {
                    let provider = div().min_w_0().max_w(rems(8.75)).truncate().child(provider);
                    provider.flex_shrink(8.).text_color(theme.muted)
                });
                let model = div().min_w_0().max_w(rems(16.25)).truncate().child(choice.model.clone());
                div().flex().min_w_0().items_center().gap_2().child(model).children(provider)
            }
            None => div().text_color(theme.muted).child("Not chosen"),
        };
        let button = Button::new(id("default"))
            .outline()
            .small()
            .min_w_0()
            .max_w_full()
            .disabled(profile.is_fixed)
            .when_some(tooltip, |button, tooltip| button.tooltip(tooltip))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .child(label)
                    .child(Icon::new(IconName::ChevronDown).xsmall().flex_none().text_color(theme.muted)),
            );
        let picker = self.picker.as_ref().filter(|(open, _)| *open == key).map(|(_, it)| it.clone());
        let this = cx.weak_entity();
        Popover::new(id("default-models"))
            .anchor(Anchor::TopRight)
            .trigger(button)
            .open(picker.is_some())
            .on_open_change(move |is_open, window, cx| {
                this.update(cx, |this, cx| {
                    let is_shown = this.picker.as_ref().is_some_and(|(open, _)| *open == key);
                    if *is_open && !is_shown {
                        this.open_picker(key.clone(), window, cx);
                    } else if !*is_open && is_shown {
                        this.picker = None;
                    }
                    cx.notify();
                })
                .ok();
            })
            .content(move |_, _, _| div().children(picker.clone()))
            .into_any_element()
    }
}

impl Render for Defaults {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let is_offered = |machine: &SharedString, name: &ProfileId| {
            !self.profiles.get(&(machine.clone(), name.clone())).is_some_and(|it| it.is_hidden)
        };
        let has_machines = self.sources.len() > 1;
        let mut lines = Vec::new();
        for source in &self.sources {
            let names = source.profiles.iter().filter(|name| is_offered(&source.machine, name));
            let mut names = names.peekable();
            if has_machines && names.peek().is_some() {
                let name = div().truncate().text_xs().text_color(theme.muted).child(source.name.clone());
                // A line between the machines.
                let line = (!lines.is_empty()).then(|| div().border_b_1().border_color(theme.border));
                lines.extend(line.map(IntoElement::into_any_element));
                lines.push(name.into_any_element());
            }
            for name in names {
                let key = (source.machine.clone(), name.clone());
                lines.push(self.row(key, source, theme, cx).into_any_element());
            }
        }
        if lines.is_empty() {
            return div();
        }
        let card = card(theme).flex().flex_col().gap_3().children(lines);
        div().flex().flex_col().gap_4().child(section("Default model", Some(ABOUT), theme)).child(card)
    }
}

/// The title and the text of the question that Hermes wants asked. The machine is only there if there are
/// several.
fn question(profile: &ProfileId, machine: Option<&str>, model: &str, words: &str) -> (String, String) {
    let short = |name: &str| match name.char_indices().nth(MAX_NAME) {
        Some((end, _)) => format!("{}…", name[..end].trim_end()),
        None => name.to_owned(),
    };
    let machine = machine.map(|machine| format!(" on {}", short(machine))).unwrap_or_default();
    let title = format!("Use this model for {}{machine}?", short(profile));
    (title, format!("Model: {model}\n\n{words}"))
}

/// Asks for the models of a profile, and which of them is its default.
pub fn options(profile: &ProfileId) -> Request {
    let path = format!("/api/model/options?profile={}", escape(profile));
    Request { method: Method::GET, path, body: None, patience: Some(READ_PATIENCE) }
}

fn set(profile: &ProfileId, choice: &Choice, is_confirmed: bool) -> Request {
    let mut body =
        json!({"scope": "main", "provider": choice.provider.as_str(), "model": choice.model.as_str()});
    if is_confirmed {
        body["confirm_expensive_model"] = true.into();
    }
    let path = format!("/api/model/set?profile={}", escape(profile));
    Request { method: Method::POST, path, body: Some(body), patience: Some(SAVE_PATIENCE) }
}

#[derive(Debug)]
enum Read {
    Models(Arc<Catalog>),
    /// Hermes has no such thing, or not for this login.
    NotOffered,
    Failed(String),
}

fn read(answer: Answer) -> Read {
    match answer {
        Answer::Said(200, it) if it["providers"].is_array() => Read::Models(Arc::new(Catalog::parse(&it))),
        // An older Hermes answers with its web page.
        Answer::Said(200..300 | 403 | 405, _) => Read::NotOffered,
        Answer::Said(404, it) if !is_about_profile(&it) => Read::NotOffered,
        Answer::Said(status, it) => Read::Failed(sentence(refusal(status, &it))),
        Answer::Lost { why, .. } => Read::Failed(sentence(why)),
    }
}

/// How it went to change the default.
#[derive(Debug, PartialEq)]
enum Written {
    Done,
    /// Hermes asks first, with these words.
    Confirm(String),
    /// Nothing changed.
    Refused {
        why: String,
        is_for_good: bool,
    },
    /// Nobody knows whether it changed.
    Lost(String),
}

fn written(answer: Answer) -> Written {
    let refused = |why: String, is_for_good| Written::Refused { why: sentence(why), is_for_good };
    match answer {
        Answer::Said(200..300, it) if it["confirm_required"] == true => {
            let text = it["confirm_message"].as_str().filter(|text| !text.is_empty());
            Written::Confirm(text.unwrap_or("This model needs your confirmation.").to_owned())
        }
        Answer::Said(200..300, it) if it["ok"] == true => Written::Done,
        Answer::Said(200..300 | 405, _) => refused(CANT.into(), true),
        Answer::Said(404, it) if !is_about_profile(&it) => refused(CANT.into(), true),
        Answer::Said(403, it) => {
            let why =
                it["detail"].as_str().map(|detail| format!("Hermes doesn't let you change it: {detail}"));
            refused(why.unwrap_or_else(|| "This login may not change it.".into()), true)
        }
        // It may fail after it saved, and something on the way may give up while Hermes goes on.
        Answer::Said(status @ (500 | 502 | 504), it) => Written::Lost(refusal(status, &it)),
        Answer::Said(status, it) => refused(refusal(status, &it), false),
        Answer::Lost { may_have_arrived: true, why } => Written::Lost(why),
        Answer::Lost { may_have_arrived: false, why } => refused(why, false),
    }
}

fn is_about_profile(answer: &serde_json::Value) -> bool {
    answer["detail"].as_str().is_some_and(|detail| detail.contains("rofile"))
}

pub fn sentence(mut text: String) -> String {
    if !text.ends_with(['.', '!', '?']) {
        text.push('.');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn said(status: u16, answer: Value) -> Answer {
        Answer::Said(status, answer)
    }

    fn lost(may_have_arrived: bool) -> Answer {
        Answer::Lost { may_have_arrived, why: "Oh".into() }
    }

    fn refused(why: &str, is_for_good: bool) -> Written {
        Written::Refused { why: why.into(), is_for_good }
    }

    #[test]
    fn the_question_says_where_the_model_is_used() {
        let (title, text) = question(&"work".into(), None, "big-model", "Costly\n$$$");
        assert_eq!(title, "Use this model for work?");
        assert_eq!(text, "Model: big-model\n\nCostly\n$$$");
        let (title, _) = question(&"work".into(), Some("My server"), "big-model", "Costly");
        assert_eq!(title, "Use this model for work on My server?");
        let long = "é".repeat(300);
        let (title, _) = question(&ProfileId::new(long.clone()), Some(&long), "big-model", "Costly");
        let short = format!("{}…", "é".repeat(MAX_NAME));
        assert_eq!(title, format!("Use this model for {short} on {short}?"));
    }

    #[test]
    fn confirms_only_when_the_user_did() {
        let choice = Choice { provider: "p".into(), model: "m".into() };
        let request = set(&"my work".into(), &choice, false);
        assert_eq!(request.path, "/api/model/set?profile=my%20work");
        assert_eq!(request.body, Some(json!({"scope": "main", "provider": "p", "model": "m"})));
        assert_eq!(set(&"work".into(), &choice, true).body.unwrap()["confirm_expensive_model"], true);
    }

    #[test]
    fn tells_the_answers_apart() {
        assert_eq!(written(said(200, json!({"ok": true, "model": "m"}))), Written::Done);
        let asks = json!({"ok": false, "confirm_required": true, "confirm_message": "Costly\n$$$"});
        assert_eq!(written(said(200, asks)), Written::Confirm("Costly\n$$$".into()));
        assert_eq!(
            written(said(400, json!({"detail": "No such model"}))),
            refused("Hermes says: No such model.", false)
        );
        assert_eq!(
            written(said(503, json!({"detail": "Restart required: old code."}))),
            refused("Hermes says: Restart required: old code.", false)
        );
        assert_eq!(written(said(403, Value::Null)), refused("This login may not change it.", true));
        assert_eq!(written(said(405, Value::Null)), refused(CANT, true));
        assert_eq!(written(said(404, json!({"detail": "Not Found"}))), refused(CANT, true));
        // An older Hermes answers with its web page.
        assert_eq!(written(said(200, Value::Null)), refused(CANT, true));
        assert_eq!(
            written(said(404, json!({"detail": "Profile 'x' does not exist."}))),
            refused("Hermes says: Profile 'x' does not exist.", false)
        );
        assert!(matches!(written(said(500, Value::Null)), Written::Lost(_)));
        assert_eq!(written(lost(true)), Written::Lost("Oh".into()));
        assert_eq!(written(lost(false)), refused("Oh.", false));
    }

    #[test]
    fn offers_nothing_where_hermes_cannot() {
        assert!(matches!(read(said(200, json!({"providers": []}))), Read::Models(_)));
        for answer in
            [said(200, Value::Null), said(403, Value::Null), said(404, json!({"detail": "Not Found"}))]
        {
            assert!(matches!(read(answer), Read::NotOffered));
        }
        assert!(matches!(read(said(503, Value::Null)), Read::Failed(_)));
        assert!(matches!(read(said(404, json!({"detail": "Profile 'x' does not exist."}))), Read::Failed(_)));
        assert!(matches!(read(lost(true)), Read::Failed(_)));
    }
}
