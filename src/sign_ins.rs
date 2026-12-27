//! Which sign-ins of providers stopped working, and how to renew them.
//!
//! Hermes watches the sign-ins of a few providers and renews them itself. If that fails, only the user can sign in
//! again, on the machine of Hermes. It says so when it changes, for all profiles, so each is asked about only once
//! for each connection.

mod renew;
mod replace;

use crate::{
    api::Session,
    chat::visible,
    gateway::{self, Gateway},
    ids::ProfileId,
    limits::Limits,
    sidebar::notice_box,
    store,
    theme::{Theme, icon_slot, profile_hue},
    transcript::one_line,
};
use anyhow::Result;
use gpui::{
    App, AppContext, AsyncApp, Context, Div, Entity, EventEmitter, Global, SharedString, Task, WeakEntity,
    Window, div, prelude::*, rems,
};
use gpui_kit::component::{Icon, IconName, Sizable, button::Button, button::ButtonVariants};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
    time::Duration,
};

/// Hermes leaves out the name of this profile.
pub const DEFAULT: &str = "default";

/// How long to wait before a question that failed is asked again. After the last one, only the next connection asks.
const PAUSES: [Duration; 3] = [Duration::from_secs(5), Duration::from_secs(30), Duration::from_secs(120)];

/// The sign-in of a provider in a profile.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Id {
    machine: SharedString,
    provider: SharedString,
    profile: ProfileId,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    /// Hermes couldn't renew it.
    Stale,
    Healthy,
    /// Hermes has none.
    Absent,
}

#[derive(Clone, Debug, PartialEq)]
struct Known {
    state: State,
    /// How Hermes calls the provider.
    label: SharedString,
    /// What renews it. It comes from Hermes, so it is only shown and copied, and never run.
    command: SharedString,
    detail: SharedString,
    /// By the clock of Hermes, so it is only compared with other times of the same machine.
    checked_at: f64,
    /// Which one of all the things that were heard said this.
    heard: u64,
}

/// What Hermes said about one sign-in.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Said {
    Stale,
    Healthy,
    Absent,
    /// Hermes couldn't check, which says nothing about the sign-in.
    Unreachable,
}

fn said(payload: &Value) -> Option<Said> {
    match payload["status"].as_str()? {
        "healthy" => Some(Said::Healthy),
        "absent" => Some(Said::Absent),
        "stale" if payload["reason"] == "probe_unreachable" => Some(Said::Unreachable),
        "stale" => Some(Said::Stale),
        _ => None,
    }
}

/// A line of Hermes in which nothing is hidden.
fn plain(value: &Value) -> SharedString {
    visible(&one_line(value.as_str().unwrap_or_default())).into()
}

/// All that is known, and what the user doesn't want to see any more.
#[derive(Default)]
struct Book {
    known: BTreeMap<Id, Known>,
    dismissed: HashSet<Id>,
    heard: u64,
}

impl Book {
    /// Takes over what Hermes says about one sign-in. Events and answers can overtake each other, so what it checked
    /// earlier is left out.
    fn take(&mut self, machine: &SharedString, profile: Option<&ProfileId>, payload: &Value) {
        let (Some(said), Some(provider)) = (said(payload), payload["provider"].as_str()) else { return };
        let named = || ProfileId::new(payload["profile"].as_str().unwrap_or(DEFAULT));
        let id = Id {
            machine: machine.clone(),
            provider: provider.to_owned().into(),
            profile: profile.cloned().unwrap_or_else(named),
        };
        let checked_at = payload["checked_at"].as_f64().unwrap_or_default();
        if self.known.get(&id).is_some_and(|known| known.checked_at > checked_at) {
            return;
        }
        self.heard += 1;
        let state = match said {
            Said::Stale => State::Stale,
            Said::Healthy => State::Healthy,
            Said::Absent => State::Absent,
            Said::Unreachable => {
                // What was known before still holds.
                if let Some(known) = self.known.get_mut(&id) {
                    (known.checked_at, known.heard) = (checked_at, self.heard);
                }
                return;
            }
        };
        if state != State::Stale {
            self.dismissed.remove(&id);
        }
        let known = Known {
            state,
            label: plain(&payload["provider_label"]),
            command: plain(&payload["cli_command"]),
            detail: plain(&payload["detail"]),
            checked_at,
            heard: self.heard,
        };
        self.known.insert(id, known);
    }

    /// Takes over all sign-ins of a profile. Hermes leaves out those that it doesn't have. What it said `since` the
    /// question is newer than its answer.
    fn take_all(&mut self, machine: &SharedString, profile: &ProfileId, answer: &Value, since: u64) {
        let Some(rows) = answer["providers"].as_array() else { return };
        rows.iter().for_each(|row| self.take(machine, Some(profile), row));
        let is_listed = |id: &Id| rows.iter().any(|row| row["provider"] == *id.provider);
        let is_gone = |id: &Id| id.machine == *machine && id.profile == *profile && !is_listed(id);
        for (id, known) in self.known.iter_mut().filter(|(id, _)| is_gone(id)) {
            if known.heard <= since {
                known.state = State::Absent;
                self.dismissed.remove(id);
            }
        }
        // It can also be from before the app was started.
        let known = &self.known;
        self.dismissed.retain(|id| !is_gone(id) || known.contains_key(id));
    }

    /// Hermes may have been started again, and its clock set. What it says next is right in any case.
    fn reconnected(&mut self, machine: &SharedString) {
        for (_, known) in self.known.iter_mut().filter(|(id, _)| id.machine == *machine) {
            known.checked_at = 0.;
        }
    }

    fn state(&self, id: &Id) -> Option<State> {
        self.known.get(id).map(|known| known.state)
    }

    /// The providers of a machine that need the user, with the profiles of each. Those are in the order of `shown`.
    fn notices(&self, machine: &SharedString, shown: &[ProfileId]) -> Vec<(SharedString, Vec<ProfileId>)> {
        let mut notices = Vec::<(SharedString, Vec<ProfileId>)>::new();
        for (id, known) in self.known.iter().filter(|(id, _)| id.machine == *machine) {
            if known.state != State::Stale || self.dismissed.contains(id) || !shown.contains(&id.profile) {
                continue;
            }
            match notices.last_mut().filter(|(provider, _)| *provider == id.provider) {
                Some((_, profiles)) => profiles.push(id.profile.clone()),
                None => notices.push((id.provider.clone(), vec![id.profile.clone()])),
            }
        }
        for (_, profiles) in &mut notices {
            profiles.sort_by_key(|profile| shown.iter().position(|it| it == profile));
        }
        notices
    }
}

/// A machine, and its profiles whose chats are shown.
pub struct Source {
    pub id: SharedString,
    pub name: SharedString,
    pub gateway: Option<Arc<Gateway>>,
    /// Its login, as long as there is a connection.
    pub session: Option<Session>,
    pub profiles: Vec<ProfileId>,
}

struct Machine {
    source: Source,
    /// The profiles that this connection has asked about.
    asked: HashSet<ProfileId>,
    /// This Hermes doesn't watch any sign-in.
    is_old: bool,
    asking: Vec<Task<()>>,
}

/// All chats and the window share it.
pub struct SignIns {
    book: Book,
    machines: Vec<Machine>,
}

/// The user wants a terminal where the sign-in of a provider can be renewed.
pub struct OpenTerminal {
    pub machine: SharedString,
    pub profile: ProfileId,
    pub provider: SharedString,
}

impl EventEmitter<OpenTerminal> for SignIns {}

struct Shared(Entity<SignIns>);

impl Global for Shared {}

impl SignIns {
    pub fn of(cx: &mut App) -> Entity<Self> {
        if !cx.has_global::<Shared>() {
            let dismissed = store::dismissed_sign_ins().into_iter();
            let dismissed = dismissed.map(|(machine, provider, profile)| Id { machine, provider, profile });
            let book = Book { dismissed: dismissed.collect(), ..Book::default() };
            let limits = Limits::of(cx);
            let sign_ins = cx.new(|cx| {
                // The names of the providers come with them.
                cx.observe(&limits, |this: &mut Self, _, cx| {
                    if this.book.known.values().any(|known| known.state == State::Stale) {
                        cx.notify();
                    }
                })
                .detach();
                Self { book, machines: Vec::new() }
            });
            cx.set_global(Shared(sign_ins));
        }
        cx.global::<Shared>().0.clone()
    }

    /// Follows the connections and the profiles, and asks Hermes about those that are new.
    pub fn set_sources(&mut self, sources: Vec<Source>, cx: &mut Context<Self>) {
        let mut before = std::mem::take(&mut self.machines);
        for source in sources {
            let old = before.iter().position(|it| it.source.id == source.id).map(|it| before.remove(it));
            let is_same = |old: &Machine| match (&old.source.gateway, &source.gateway) {
                (Some(old), Some(new)) => Arc::ptr_eq(old, new),
                (old, new) => old.is_none() && new.is_none(),
            };
            let machine = match old {
                Some(old) if is_same(&old) => Machine { source, ..old },
                _ => {
                    self.book.reconnected(&source.id);
                    Machine { source, asked: HashSet::new(), is_old: false, asking: Vec::new() }
                }
            };
            self.machines.push(machine);
        }
        for machine in self.machines.iter_mut().filter(|it| !it.is_old) {
            let Some(gateway) = &machine.source.gateway else { continue };
            for profile in &machine.source.profiles {
                if machine.asked.insert(profile.clone()) {
                    let (id, profile, gateway) =
                        (machine.source.id.clone(), profile.clone(), gateway.clone());
                    machine
                        .asking
                        .push(cx.spawn(async move |this, cx| ask(this, id, profile, gateway, cx).await));
                }
            }
        }
        cx.notify();
    }

    /// Hermes said that a sign-in changed.
    pub fn heard(&mut self, machine: &SharedString, payload: &Value, cx: &mut Context<Self>) {
        self.change(cx, |book| book.take(machine, None, payload));
    }

    /// The machine is gone, or has another login.
    pub fn forget(&mut self, machine: &SharedString, cx: &mut Context<Self>) {
        self.machines.retain(|it| it.source.id != *machine);
        self.change(cx, |book| {
            book.known.retain(|id, _| id.machine != *machine);
            book.dismissed.retain(|id| id.machine != *machine);
        });
    }

    fn change(&mut self, cx: &mut Context<Self>, act: impl FnOnce(&mut Book)) {
        let before = self.book.dismissed.clone();
        act(&mut self.book);
        if self.book.dismissed != before {
            let dismissed = self.book.dismissed.iter().cloned();
            store::save_dismissed_sign_ins(
                dismissed.map(|it| (it.machine, it.provider, it.profile)).collect(),
            );
        }
        cx.notify();
    }

    fn machine(&self, id: &SharedString) -> Option<&Source> {
        self.machines.iter().map(|it| &it.source).find(|it| it.id == *id)
    }

    /// Whether Hermes couldn't renew the sign-in that a profile has for a provider.
    pub fn is_stale(&self, machine: &SharedString, profile: &ProfileId, provider: &str) -> bool {
        let provider = provider.to_owned().into();
        let id = Id { machine: machine.clone(), provider, profile: profile.clone() };
        self.book.state(&id) == Some(State::Stale)
    }

    /// How Hermes calls a provider with its sign-in.
    fn label(&self, provider: &SharedString) -> Option<SharedString> {
        let mut known = self.book.known.iter().filter(|(id, _)| id.provider == *provider);
        known.find(|(_, known)| !known.label.is_empty()).map(|(_, known)| known.label.clone())
    }
}

/// The name of a provider that the app has everywhere, or else the one that comes with the sign-in.
fn name(provider: &SharedString, cx: &mut App) -> SharedString {
    let name = Limits::of(cx).read(cx).provider_name(provider);
    name.or_else(|| SignIns::of(cx).read(cx).label(provider)).unwrap_or_else(|| provider.clone())
}

/// Asks about the sign-ins of a profile, which also makes Hermes watch them.
async fn ask(
    this: WeakEntity<SignIns>,
    machine: SharedString,
    profile: ProfileId,
    gateway: Arc<Gateway>,
    cx: &mut AsyncApp,
) {
    for pause in PAUSES.map(Some).into_iter().chain([None]) {
        let Ok(since) = this.read_with(cx, |this, _| this.book.heard) else { return };
        let error = match gateway.call("provider.auth.status", json!({"profile": &*profile})).await {
            Ok(answer) => {
                let take = |book: &mut Book| book.take_all(&machine, &profile, &answer, since);
                this.update(cx, |this, cx| this.change(cx, take)).ok();
                return;
            }
            Err(error) => error,
        };
        if gateway::is_unknown(&error) {
            this.update(cx, |this, cx| {
                // It may have been a newer one before.
                this.book.known.retain(|id, _| id.machine != machine);
                if let Some(machine) = this.machines.iter_mut().find(|it| it.source.id == machine) {
                    machine.is_old = true;
                }
                cx.notify();
            })
            .ok();
            return;
        }
        let Some(pause) = pause else { return };
        cx.background_executor().timer(pause).await;
    }
}

/// Has Hermes check a sign-in now. The result is what it found, and the event about it can come before.
async fn check(
    this: &WeakEntity<SignIns>,
    id: &Id,
    gateway: &Gateway,
    cx: &mut AsyncApp,
) -> Result<Option<Said>> {
    let params = json!({"provider": &*id.provider, "profile": &*id.profile});
    let answer = gateway.call("provider.auth.refresh", params).await?;
    let health = &answer["health"];
    this.update(cx, |this, cx| this.change(cx, |book| book.take(&id.machine, Some(&id.profile), health)))?;
    Ok(said(health))
}

/// Says that a provider needs a new sign-in, in the same words everywhere.
pub fn title(provider: &SharedString, cx: &mut App) -> SharedString {
    format!("{} needs a new sign-in", name(provider, cx)).into()
}

/// The button that opens the dialog about a provider in these profiles.
pub fn renew_button(
    button: Button,
    machine: SharedString,
    provider: SharedString,
    profiles: Vec<ProfileId>,
) -> Button {
    button.label("How to renew").outline().on_click(move |_, window, cx| {
        renew::open(machine.clone(), provider.clone(), profiles.clone(), window, cx);
    })
}

/// The notices below the list, if there are any. If there are `several` machines, each says which one it is about.
pub fn notices(several: bool, theme: Theme, window: &mut Window, cx: &mut App) -> Option<Div> {
    let sign_ins = SignIns::of(cx);
    let mut found = Vec::new();
    for machine in sign_ins.read(cx).machines.iter().map(|it| &it.source) {
        for (provider, profiles) in sign_ins.read(cx).book.notices(&machine.id, &machine.profiles) {
            let name = several.then(|| machine.name.clone());
            found.push((machine.id.clone(), name, machine.profiles.len() > 1, provider, profiles));
        }
    }
    let boxes = found.into_iter().map(|(machine, name, has_profiles, provider, profiles)| {
        let id = |what: &str| SharedString::from(format!("{what}-{machine}-{provider}"));
        let sign = Icon::new(IconName::TriangleAlert).xsmall().text_color(theme.warning);
        let names = profiles.iter().filter(|_| has_profiles).map(|profile| {
            let color = theme.tag(profile_hue(profile));
            div().min_w_0().truncate().text_color(color).child(profile.text())
        });
        let machine_name = name.map(|name| div().min_w_0().truncate().text_color(theme.faint).child(name));
        let has_place = has_profiles || machine_name.is_some();
        let place = div().flex().flex_wrap().gap_x_2().children(machine_name).children(names);
        let why = "Until then, messages and routines that use it may fail.";
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(title(&provider, cx))
            .when(has_place, |text| text.child(place))
            .child(div().text_color(theme.muted).child(why));
        let text = div().flex().gap_2().child(icon_slot().h(rems(1.)).child(sign)).child(text);
        let button = |what: &str| Button::new(id(what)).small();
        let renew = renew_button(button("renew"), machine.clone(), provider.clone(), profiles.clone());
        let ids = profiles.into_iter().map(|profile| Id {
            machine: machine.clone(),
            provider: provider.clone(),
            profile,
        });
        let (ids, sign_ins) = (ids.collect::<Vec<_>>(), sign_ins.clone());
        let dismiss = button("dismiss").ghost().label("Dismiss").on_click(move |_, _, cx| {
            sign_ins.update(cx, |this, cx| this.change(cx, |book| book.dismissed.extend(ids.clone())));
        });
        notice_box(theme, text, vec![dismiss, renew])
    });
    let boxes = boxes.collect::<Vec<_>>();
    if boxes.is_empty() {
        return None;
    }
    // The list keeps most of the space.
    let most = (window.viewport_size().height * 0.3).max(window.rem_size() * 8.);
    let area = div().id("sign-ins").max_h(most).overflow_y_scroll().children(boxes);
    Some(div().flex_none().max_h(most).min_h(rems(0.)).child(area))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: SharedString = SharedString::new_static("home");
    const MAIN: SharedString = SharedString::new_static(DEFAULT);
    const WORK: SharedString = SharedString::new_static("work");

    fn payload(provider: &str, status: &str, checked_at: f64) -> Value {
        json!({"provider": provider, "provider_label": "Anthropic", "status": status, "checked_at": checked_at,
            "cli_command": "hermes auth add anthropic --type oauth"})
    }

    fn unreachable(checked_at: f64) -> Value {
        let mut payload = payload("anthropic", "stale", checked_at);
        payload["reason"] = "probe_unreachable".into();
        payload
    }

    fn of_work(mut payload: Value) -> Value {
        payload["profile"] = "work".into();
        payload
    }

    fn shown(book: &Book) -> Vec<(SharedString, Vec<SharedString>)> {
        let notices = book.notices(&HOME, &[ProfileId::new(MAIN), ProfileId::new(WORK)]);
        notices.into_iter().map(|(name, of)| (name, of.iter().map(ProfileId::text).collect())).collect()
    }

    fn id(profile: SharedString) -> Id {
        Id { machine: HOME, provider: "anthropic".into(), profile: ProfileId::new(profile) }
    }

    #[test]
    fn a_notice_goes_away_by_itself() {
        let mut book = Book::default();
        book.take(&HOME, None, &payload("anthropic", "stale", 1.));
        assert_eq!(shown(&book), [("anthropic".into(), vec![MAIN])]);
        // An answer that was overtaken by the event.
        book.take(&HOME, None, &payload("anthropic", "healthy", 3.));
        book.take(&HOME, Some(&ProfileId::new(MAIN.clone())), &payload("anthropic", "stale", 2.));
        assert!(shown(&book).is_empty());
    }

    #[test]
    fn profiles_with_the_same_provider_are_one_notice() {
        let mut book = Book::default();
        book.take(&HOME, None, &of_work(payload("anthropic", "stale", 1.)));
        book.take(&HOME, None, &payload("nous", "stale", 1.));
        book.take(&HOME, None, &payload("anthropic", "stale", 1.));
        assert_eq!(shown(&book), [("anthropic".into(), vec![MAIN, WORK]), ("nous".into(), vec![MAIN])]);
        assert_eq!(
            book.notices(&HOME, &[ProfileId::new(WORK)]),
            [("anthropic".into(), vec![ProfileId::new(WORK)])],
            "one is hidden"
        );
        assert!(book.notices(&"server".into(), &[ProfileId::new(MAIN), ProfileId::new(WORK)]).is_empty());
    }

    #[test]
    fn a_check_that_failed_says_nothing() {
        let mut book = Book::default();
        book.take(&HOME, None, &unreachable(1.));
        assert!(shown(&book).is_empty());
        book.take(&HOME, None, &payload("anthropic", "stale", 2.));
        book.take(&HOME, None, &unreachable(3.));
        assert_eq!(shown(&book).len(), 1, "it is as it was before");
        book.take(&HOME, None, &payload("anthropic", "healthy", 4.));
        book.take(&HOME, None, &unreachable(5.));
        assert!(shown(&book).is_empty());
    }

    #[test]
    fn stays_dismissed_until_it_worked_again() {
        let mut book = Book::default();
        book.take(&HOME, None, &payload("anthropic", "stale", 1.));
        book.dismissed.insert(id(MAIN));
        book.take(&HOME, None, &payload("anthropic", "stale", 2.));
        book.take(&HOME, None, &unreachable(3.));
        assert!(shown(&book).is_empty());
        book.take(&HOME, None, &payload("anthropic", "healthy", 4.));
        book.take(&HOME, None, &payload("anthropic", "stale", 5.));
        assert_eq!(shown(&book).len(), 1);
        // The same after a start, when only the answer is there.
        let mut book = Book { dismissed: HashSet::from([id(MAIN), id(WORK)]), ..Book::default() };
        book.take_all(&HOME, &ProfileId::new(MAIN.clone()), &json!({"providers": []}), 0);
        assert_eq!(book.dismissed, HashSet::from([id(WORK)]));
    }

    #[test]
    fn an_answer_leaves_out_what_is_gone() {
        let mut book = Book::default();
        book.take(&HOME, None, &payload("anthropic", "stale", 1.));
        book.take(&HOME, None, &of_work(payload("anthropic", "stale", 1.)));
        let since = book.heard;
        book.take(&HOME, None, &payload("nous", "stale", 2.));
        book.take_all(&HOME, &ProfileId::new(MAIN.clone()), &json!({"providers": []}), since);
        assert_eq!(shown(&book), [("anthropic".into(), vec![WORK]), ("nous".into(), vec![MAIN])]);
        assert_eq!(book.state(&id(MAIN)), Some(State::Absent));
        // No list is no answer.
        book.take_all(&HOME, &ProfileId::new(WORK.clone()), &json!({}), book.heard);
        assert_eq!(shown(&book).len(), 2);
    }

    #[test]
    fn a_new_connection_can_have_an_earlier_clock() {
        let mut book = Book::default();
        book.take(&HOME, None, &payload("anthropic", "stale", 900.));
        book.reconnected(&HOME);
        assert_eq!(shown(&book).len(), 1, "it stays until Hermes says something else");
        book.take_all(
            &HOME,
            &ProfileId::new(MAIN.clone()),
            &json!({"providers": [payload("anthropic", "healthy", 5.)]}),
            book.heard,
        );
        assert!(shown(&book).is_empty());
    }

    #[test]
    fn takes_only_what_it_understands() {
        let mut book = Book::default();
        for payload in [json!({}), json!({"provider": "anthropic"}), payload("anthropic", "new_word", 1.)] {
            book.take(&HOME, None, &payload);
        }
        assert!(book.known.is_empty());
        let mut hidden = payload("anthropic", "stale", 1.);
        hidden["cli_command"] = "hermes auth\n\u{202e}add".into();
        book.take(&HOME, None, &hidden);
        let command = &book.known[&id(MAIN)].command;
        assert!(!command.contains('\n') && !command.contains('\u{202e}'), "{command}");
    }
}
