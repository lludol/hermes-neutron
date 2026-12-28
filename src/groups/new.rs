//! Where the user chooses who takes part in a new group.

use super::{
    agents::{Abilities, Agent, Draft, LEAST, MOST, Problem, draft, shorten, to_ask},
    saved::{self, Reach, Reaches},
    setup::{Calls, Connection, Place, Plan},
};
use crate::{
    ago::now,
    gateway,
    ids::{ProfileId, RoomId},
    theme::{Theme, beside_text, icon_slot, loader, profile_dot, profile_hue, title_tooltip},
};
use gpui::{
    Context, Div, Entity, EventEmitter, FontWeight, SharedString, Stateful, Task, Window, div, prelude::*,
    px, rems,
};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
};
use serde_json::json;
use std::collections::HashSet;

pub enum NewGroupEvent {
    Make(Box<Plan>),
    Close,
}

/// A machine whose profiles can be chosen.
pub struct Source {
    pub id: SharedString,
    pub name: SharedString,
    /// There is none while it isn't connected.
    pub connection: Option<Connection>,
    /// Its Hermes doesn't know groups.
    pub is_old: bool,
    pub shown: Vec<ProfileId>,
    pub all: Vec<ProfileId>,
}

pub struct NewGroup {
    agents: Vec<Agent>,
    has_machines: bool,
    /// The connected machines, which are asked once about those that are saved there. The questions end with the dialog.
    machines: Vec<(SharedString, Connection)>,
    reaches: Reaches,
    asking: Vec<Task<()>>,
    /// The indices of the chosen agents, in the order of the choice.
    picks: Vec<usize>,
    name: Entity<InputState>,
    /// What stands there if the user gives none.
    usual_name: String,
    /// The room of the group that is being made, or that was tried last.
    room: RoomId,
    is_busy: bool,
    /// What the hint said about the group that is being made. What the machines answer later doesn't change it.
    made_hint: String,
    error: Option<SharedString>,
    /// The same plan again, since the first try may have made the group.
    again: Option<Plan>,
    /// Machines that couldn't reach the other ones, so another one should keep the group.
    tried: HashSet<SharedString>,
}

impl EventEmitter<NewGroupEvent> for NewGroup {}

/// The box around the agents that can be chosen.
pub(super) fn agent_list(window: &Window) -> Stateful<Div> {
    // The rest of the box and the bar above it need space too.
    let free = window.viewport_size().height - rems(18.).to_pixels(window.rem_size());
    let height = free.min(rems(30.).to_pixels(window.rem_size())).max(px(120.));
    div().id("agents").flex().flex_col().max_h(height).overflow_y_scroll()
}

/// An agent that can be chosen, and in a few words what has to be known about it, such as why it can't be.
pub(super) fn agent_row(
    index: usize,
    profile: &ProfileId,
    is_picked: bool,
    is_loading: bool,
    about: Option<SharedString>,
    can_click: bool,
    theme: Theme,
) -> Stateful<Div> {
    let color = theme.tag(profile_hue(profile));
    let name = div().flex().flex_none().max_w(rems(11.)).items_center().gap_2();
    let name = name.child(beside_text().child(profile_dot(color)));
    let name = name.child(div().min_w_0().truncate().child(profile.text()));
    let name = if about.is_some() && !is_picked { name.opacity(0.45) } else { name };
    div()
        .id(("agent", index))
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .h(rems(1.875))
        .px_2()
        .rounded_md()
        .when(can_click, |row| row.cursor_pointer().hover(|style| style.bg(theme.hover)))
        .child(icon_slot().map(|slot| match (is_picked, is_loading) {
            (true, _) => slot.child(Icon::new(IconName::Check).xsmall().text_color(theme.accent)),
            (false, true) => slot.child(loader(12., theme.muted)),
            (false, false) => slot,
        }))
        .child(name)
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .justify_end()
                .text_xs()
                .text_color(theme.muted)
                .children(about.map(|about| div().min_w_0().truncate().child(about))),
        )
}

impl NewGroup {
    pub fn new(sources: Vec<Source>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        cx.subscribe_in(&name, window, |this, _, event, _, cx| match event {
            InputEvent::PressEnter { .. } => this.make(cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        })
        .detach();
        let has_machines = sources.len() > 1;
        let connected = |source: &Source| Some((source.id.clone(), source.connection.clone()?));
        let machines = sources.iter().filter_map(connected).collect();
        let mut agents = Vec::new();
        for source in sources {
            for profile in &source.all {
                let place = Place { machine: source.id.clone(), profile: profile.clone() };
                let problem = match &source.connection {
                    _ if source.is_old => Some("Its Hermes is too old for groups"),
                    None => Some("Not connected"),
                    Some(connection) => {
                        Self::ask(connection.clone(), place.clone(), cx);
                        None
                    }
                };
                agents.push(Agent {
                    place,
                    machine_name: source.name.clone(),
                    is_hidden: !source.shown.contains(profile),
                    abilities: problem.map(|problem| Err(problem.to_owned())),
                });
            }
        }
        Self {
            agents,
            has_machines,
            machines,
            reaches: Reaches::new(),
            asking: Vec::new(),
            picks: Vec::new(),
            name,
            usual_name: String::new(),
            room: RoomId::default(),
            is_busy: false,
            made_hint: String::new(),
            error: None,
            again: None,
            tried: HashSet::new(),
        }
    }

    /// Asks what a profile can do in groups.
    fn ask(connection: Connection, place: Place, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let answer = connection.call("groups.capabilities", json!({"profile": place.profile})).await;
            let abilities = match answer {
                Ok(answer) => Ok(Abilities::parse(&place.profile, &answer)),
                Err(error) if gateway::is_unknown(&error) => Err("Its Hermes is too old for groups".into()),
                Err(error) if super::is_refused(&error, "profile_mismatch") => {
                    Err("Its Hermes doesn't run this profile".into())
                }
                Err(error) => Err(super::reason(&error)),
            };
            this.update(cx, |this, cx| {
                if let Some(agent) = this.agents.iter_mut().find(|agent| agent.place == place) {
                    agent.abilities = Some(abilities);
                }
                this.ask_about_saved(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks the machines that could keep the group which agents they reach over those that are saved there. This waits
    /// until all agents are known, since only then it's clear who has to be asked about whom.
    fn ask_about_saved(&mut self, cx: &mut Context<Self>) {
        if self.agents.iter().any(|agent| agent.abilities.is_none()) {
            return;
        }
        for (machine, connection) in &self.machines {
            let Some((installation, profile, others)) = to_ask(&self.agents, machine) else { continue };
            // Two connections can lead to the same Hermes.
            if self.reaches.contains_key(&installation) {
                continue;
            }
            self.reaches.insert(installation.clone(), Reach::Asking);
            let connection = connection.clone();
            self.asking.push(cx.spawn(async move |this, cx| {
                let reach =
                    saved::ask(&connection, &profile, &others).await.map_or(Reach::Failed, Reach::Known);
                this.update(cx, |this, cx| {
                    this.reaches.insert(installation, reach);
                    cx.notify();
                })
                .ok();
            }));
        }
    }

    /// Whether the user can only wait, or try the same again.
    fn is_fixed(&self) -> bool {
        self.is_busy || self.again.is_some()
    }

    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.is_fixed() {
            return;
        }
        match self.picks.iter().position(|pick| *pick == index) {
            Some(place) => _ = self.picks.remove(place),
            None => self.picks.push(index),
        }
        self.error = None;
        cx.notify();
    }

    fn draft(&self) -> Result<Draft, Problem> {
        draft(&self.agents, &self.picks, &self.tried, &self.reaches)
    }

    fn make(&mut self, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        self.made_hint = self.hint();
        let plan = match (self.again.take(), self.draft()) {
            (Some(plan), _) => plan,
            (None, Ok(draft)) => {
                let name = Some(shorten(&self.name.read(cx).value())).filter(|name| !name.is_empty());
                Plan {
                    room: RoomId::new(uuid::Uuid::new_v4().to_string()),
                    name: name.unwrap_or(draft.usual_name),
                    members: draft.members,
                    home: draft.home,
                    authority: draft.authority,
                    guests: draft.guests,
                    made_at: now(),
                    invited: Vec::new(),
                    is_given_up: false,
                }
            }
            (None, Err(_)) => return,
        };
        self.is_busy = true;
        self.room = plan.room.clone();
        self.error = None;
        cx.emit(NewGroupEvent::Make(Box::new(plan)));
        cx.notify();
    }

    pub fn is_making(&self, room: &RoomId) -> bool {
        self.is_busy && self.room == *room
    }

    /// Says why there is no group. `again` is the plan if it can be tried once more, and `home` a machine that
    /// can't keep the group.
    pub fn failed(
        &mut self,
        error: SharedString,
        again: Option<Plan>,
        home: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.is_busy = false;
        self.error = Some(error);
        self.again = again;
        self.tried.extend(home);
        cx.notify();
    }

    /// Why an agent can't be added to the chosen ones. The outer one is missing while that isn't known.
    fn problem(&self, index: usize) -> Option<Option<String>> {
        let agent = &self.agents[index];
        let Some(abilities) = &agent.abilities else { return None };
        if let Err(error) = abilities {
            return Some(Some(error.clone()));
        }
        if self.picks.contains(&index) {
            return Some(None);
        }
        let picks: Vec<_> = self.picks.iter().copied().chain([index]).collect();
        Some(match draft(&self.agents, &picks, &self.tried, &self.reaches) {
            Err(Problem::Unknown) => return None,
            Ok(_) | Err(Problem::TooFew) => None,
            Err(Problem::TooMany) => Some(format!("A group has at most {MOST} agents")),
            Err(Problem::Never(reason)) => Some(reason),
        })
    }

    fn row(&self, index: usize, theme: Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let agent = &self.agents[index];
        let is_picked = self.picks.contains(&index);
        let problem = self.problem(index);
        let is_loading = problem.is_none();
        let problem = problem.flatten().map(SharedString::from);
        let can_click = !self.is_fixed() && !is_loading && (problem.is_none() || is_picked);
        let is_asking = is_loading && agent.abilities.is_some();
        agent_row(index, &agent.place.profile, is_picked, is_loading, problem.clone(), can_click, theme)
            .when(can_click, |row| row.on_click(cx.listener(move |this, _, _, cx| this.toggle(index, cx))))
            .when_some(problem, |row, problem| row.tooltip(title_tooltip(problem)))
            .when(is_asking, |row| {
                row.tooltip(title_tooltip("Finding out which machine can reach it".into()))
            })
    }

    /// The agents that can be chosen, by their machines.
    fn list(&self, theme: Theme, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut list = agent_list(window);
        let mut machine = None;
        for (index, agent) in self.agents.iter().enumerate().filter(|(_, agent)| !agent.is_hidden) {
            // Two connections can lead to the same Hermes.
            let is_same = |other: &Agent| match (&other.abilities, &agent.abilities) {
                (Some(Ok(one)), Some(Ok(other))) => one.installation == other.installation,
                _ => false,
            };
            let is_double = |other: &Agent| {
                !other.is_hidden && other.place.profile == agent.place.profile && is_same(other)
            };
            if self.agents[..index].iter().any(is_double) {
                continue;
            }
            if self.has_machines && machine != Some(&agent.place.machine) {
                let title = div().flex().flex_none().items_center().px_2().h(rems(1.875)).text_xs();
                let name =
                    div().truncate().font_weight(FontWeight::SEMIBOLD).child(agent.machine_name.clone());
                list = list.child(title.text_color(theme.muted).child(name));
            }
            machine = Some(&agent.place.machine);
            list = list.child(self.row(index, theme, cx));
        }
        list
    }

    /// Says what is missing, or where the group will be.
    fn hint(&self) -> String {
        if self.is_fixed() {
            return self.made_hint.clone();
        }
        match self.draft() {
            // There is always a line, so that the buttons stay where they are.
            Ok(draft) if draft.guests.is_empty() => "Each of them sees what the others say.".into(),
            Ok(draft) => format!("{} keeps this group, and asks the others.", draft.home_name),
            Err(Problem::TooFew) if self.picks.is_empty() => {
                format!("Choose {LEAST} to {MOST} agents. They see what the others say.")
            }
            Err(Problem::TooFew) => format!("Choose at least {LEAST} agents."),
            Err(Problem::TooMany) => format!("Choose at most {MOST} agents."),
            Err(Problem::Unknown) => "Finding out which machine can reach them…".into(),
            Err(Problem::Never(reason)) => format!("{reason}."),
        }
    }
}

impl Render for NewGroup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let draft = self.draft();
        let usual = draft.as_ref().map(|draft| draft.usual_name.clone()).unwrap_or_else(|_| "Name".into());
        if self.usual_name != usual {
            self.usual_name = usual.clone();
            self.name.update(cx, |name, cx| name.set_placeholder(usual, window, cx));
        }
        let label = match (self.is_busy, &self.again) {
            (true, _) => "Creating…",
            (false, Some(_)) => "Try again",
            (false, None) => "Create group",
        };
        let can_make = !self.is_busy && (self.again.is_some() || draft.is_ok());
        let make = Button::new("make-group").small().primary().label(label).disabled(!can_make);
        let cancel = Button::new("cancel-group").small().outline().label("Cancel");
        let hint = self.hint();
        div()
            .w(rems(26.25))
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .child(div().px_2().font_weight(FontWeight::SEMIBOLD).child("New group"))
            .child(self.list(theme, window, cx))
            .child(div().px_2().text_xs().text_color(theme.muted).child(hint))
            .children(self.error.clone().map(|it| div().px_2().text_xs().text_color(theme.error).child(it)))
            .child(Input::new(&self.name).small().disabled(self.is_fixed()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(make.on_click(cx.listener(|this, _, _, cx| this.make(cx))))
                    .child(cancel.on_click(cx.listener(|_, _, _, cx| cx.emit(NewGroupEvent::Close)))),
            )
    }
}
