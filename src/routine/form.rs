//! Where the user makes a routine or changes one. Only what changed goes to Hermes, so a routine keeps what this
//! form doesn't know.

use super::{
    RoutineEvent, RoutineView,
    choices::{Filled, Offers},
};
use crate::{
    ago::{WEEKDAYS, until, when},
    ask,
    chat::column,
    ids::ProfileId,
    models,
    routines::{
        Created, Routines,
        due::Change,
        job::{Fields, INBOX, NOWHERE, Routine, State, Target, is_once, target_name},
        schedule::{Clock, Schedule, Simple, parse_clock},
    },
    theme::{Theme, loader},
};
use gpui::{Context, Div, Entity, FontWeight, SharedString, Task, Window, div, prelude::*, rems};
use gpui_kit::component::{
    Disableable, IndexPath, Selectable, Sizable,
    button::{Button, ButtonVariants},
    calendar::Date,
    date_picker::{DatePicker, DatePickerEvent, DatePickerState},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    searchable_list::{SearchableListItem, SearchableVec},
    select::{Select, SelectEvent, SelectState},
};
use jiff::{
    Timestamp,
    civil::{DateTime, Time, Weekday},
    tz::TimeZone,
};

/// Longer lists can be searched.
const MAX_WITHOUT_SEARCH: usize = 15;

/// One of several things that the user can choose.
#[derive(Clone)]
pub(super) struct Choice<T> {
    pub value: T,
    pub title: SharedString,
}

impl<T: Clone + PartialEq + 'static> SearchableListItem for Choice<T> {
    type Value = T;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &T {
        &self.value
    }
}

pub(super) type Choices<T> = SelectState<SearchableVec<Choice<T>>>;

/// How often a routine runs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Daily,
    Weekly,
    Hourly,
    Once,
    Custom,
}

impl Kind {
    const ALL: [Self; 5] = [Self::Daily, Self::Weekly, Self::Hourly, Self::Once, Self::Custom];

    fn title(self) -> &'static str {
        match self {
            Self::Daily => "Every day",
            Self::Weekly => "On some days",
            Self::Hourly => "Every hour",
            Self::Once => "Once",
            Self::Custom => "Something else",
        }
    }
}

/// What the fields for the schedule show.
struct When {
    kind: Kind,
    time: String,
    days: [bool; 7],
    minute: usize,
    date: Option<Date>,
    custom: String,
}

impl When {
    fn new(schedule: &Simple) -> Self {
        let mut when = Self {
            kind: Kind::Daily,
            time: "09:00".into(),
            days: [false; 7],
            minute: 0,
            date: None,
            custom: String::new(),
        };
        let clock = |hour: usize, minute: usize| format!("{hour:02}:{minute:02}");
        match schedule {
            Simple::Daily { hour, minute } => when.time = clock(*hour, *minute),
            Simple::Weekly { days, hour, minute } => {
                (when.kind, when.days, when.time) = (Kind::Weekly, *days, clock(*hour, *minute));
            }
            Simple::Hourly { minute } => (when.kind, when.minute) = (Kind::Hourly, *minute),
            Simple::Once(at) => {
                (when.kind, when.date) = (Kind::Once, Some(Date::Single(Some(at.date()))));
                when.time = clock(at.hour() as usize, at.minute() as usize);
            }
            Simple::Custom(text) => (when.kind, when.custom) = (Kind::Custom, text.clone()),
        }
        when
    }
}

/// What a template fills in, to see whether the user changed it.
#[derive(PartialEq)]
struct Draft {
    name: SharedString,
    prompt: SharedString,
    schedule: Result<Simple, &'static str>,
    skills: Vec<String>,
}

/// A machine and a profile on it.
pub(super) type Home = (SharedString, ProfileId);

pub struct Form {
    /// The fields as they are in Hermes, for a routine that is there already.
    pub(super) old: Option<Fields>,
    /// The schedule that the form showed at first. As long as it is the same, Hermes keeps its own text.
    first: Simple,
    /// The clock that the times are for.
    clock: Clock,
    /// Hermes needs the zone of the user to know what the times mean.
    needs_zone: bool,
    /// It asks no agent, so there is nothing to choose for one.
    pub(super) is_script: bool,
    /// The model is at an address of its own, which only belongs to it.
    pub(super) has_address: bool,
    pub(super) home: Option<Home>,
    homes: Entity<Choices<Home>>,
    name: Entity<InputState>,
    prompt: Entity<TextareaState>,
    kind: Kind,
    kinds: Entity<Choices<Kind>>,
    time: Entity<InputState>,
    /// The days as cron counts them.
    days: [bool; 7],
    minute: Entity<InputState>,
    date: Entity<DatePickerState>,
    custom: Entity<InputState>,
    deliver: String,
    /// Where the template sends the results, until that is offered or the user chooses.
    wanted: Option<String>,
    targets: Vec<Target>,
    places: Entity<Choices<SharedString>>,
    asking: Task<()>,
    pub(super) skills: Vec<String>,
    pub(super) model: Option<models::Choice>,
    pub(super) offers: Offers,
    /// The template that it began with, and the answers to its questions.
    pub(super) filled: Option<Filled>,
    /// What a new form had before the user changed anything.
    untouched: Option<Draft>,
    pub(super) is_saving: bool,
    pub error: Option<SharedString>,
    /// A try to make it may have worked.
    is_uncertain: bool,
    /// Hermes doesn't know the zone of the user, and has said so.
    is_without_zone: bool,
}

/// Makes a list to choose from, and calls `choose` with what the user chose.
pub(super) fn choices<T: Clone + PartialEq + 'static>(
    all: Vec<Choice<T>>,
    current: Option<&T>,
    window: &mut Window,
    cx: &mut Context<RoutineView>,
    choose: impl Fn(&mut RoutineView, T, &mut Window, &mut Context<RoutineView>) + 'static,
) -> Entity<Choices<T>> {
    let has_search = all.len() > MAX_WITHOUT_SEARCH;
    let list = cx.new(|cx| {
        let mut list =
            SelectState::new(SearchableVec::new(all), None::<IndexPath>, window, cx).searchable(has_search);
        if let Some(current) = current {
            list.set_selected_value(current, window, cx);
        }
        list
    });
    cx.subscribe_in(&list, window, move |this, _, SelectEvent::Confirm(picked), window, cx| {
        if let Some(picked) = picked.clone() {
            choose(this, picked, window, cx);
            cx.notify();
        }
    })
    .detach();
    list
}

fn input(
    text: String,
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<RoutineView>,
) -> Entity<InputState> {
    let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(text));
    cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
        InputEvent::PressEnter { .. } => this.save(window, cx),
        // Below it stands what it means.
        InputEvent::Change => cx.notify(),
        _ => {}
    })
    .detach();
    input
}

impl Form {
    /// The form for `routine`, or for a new one in the profile `home`.
    pub fn new(
        routine: Option<&Routine>,
        home: Option<Home>,
        routines: &Entity<Routines>,
        window: &mut Window,
        cx: &mut Context<RoutineView>,
    ) -> Self {
        let user = routines.read(cx).zone.clone();
        let first = routine.map(|routine| Simple::from(&routine.schedule, &user));
        let first = first.unwrap_or(Simple::Daily { hour: 9, minute: 0 });
        let tomorrow = Timestamp::now().to_zoned_datetime(user.clone()).date();
        let when = When::new(&first);
        let date = when.date.unwrap_or(Date::Single(Some(tomorrow.tomorrow().unwrap_or(tomorrow))));
        let old_schedule = routine.and_then(|routine| Schedule::parse(&routine.schedule));
        // What says nothing about a clock says nothing about whose clock it is.
        let has_clock = routine.is_some() && old_schedule.is_none_or(|schedule| schedule.is_clock());
        let clock = match routine {
            Some(routine) if has_clock => routine.clock.clone(),
            _ => Clock { zone: user, name: None },
        };
        let old = routine.map(|routine| Fields {
            name: routine.name.clone(),
            prompt: routine.prompt.clone(),
            schedule: routine.schedule.clone(),
            deliver: routine.deliver.clone(),
            zone: None,
            skills: routine.skills.clone(),
            model: routine.model.clone(),
        });
        let fields = old.clone().unwrap_or_default();

        let prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 16)
                .placeholder("What Hermes does each time")
                .default_value(fields.prompt)
        });
        cx.subscribe_in(&prompt, window, |_, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let date = cx.new(|cx| {
            let mut state = DatePickerState::new(window, cx)
                .date_format("%a %-d %b %Y")
                .first_day_of_week(Weekday::Monday);
            state.set_date(date, window, cx);
            state
        });
        cx.subscribe_in(&date, window, |_, _, DatePickerEvent::Change(_), _, cx| cx.notify()).detach();

        let all = Kind::ALL.map(|kind| Choice { value: kind, title: kind.title().into() });
        let kinds = choices(all.to_vec(), Some(&when.kind), window, cx, |this, kind, _, _| {
            this.change_form(|form| form.kind = kind);
        });
        let homes = routines.read(cx).homes(cx).into_iter().map(|(id, profile, machine)| {
            let title = match machine {
                Some(machine) => format!("{machine} · {profile}").into(),
                None => profile.text(),
            };
            Choice { value: (id, profile), title }
        });
        let homes = homes.collect();
        let homes = choices(homes, home.as_ref(), window, cx, |this, home, window, cx| {
            // Another machine may know the zone.
            this.change_form(|form| (form.home, form.is_without_zone) = (Some(home), false));
            this.ask_targets(window, cx);
            // Another profile has other models, skills and templates.
            this.ask_choices(cx);
        });
        let places = choices(Vec::new(), None, window, cx, |this, place: SharedString, _, _| {
            this.change_form(|form| (form.deliver, form.wanted) = (place.to_string(), None));
        });
        let mut form = Self {
            old,
            first,
            clock,
            needs_zone: !has_clock,
            is_script: routine.is_some_and(|routine| routine.script.is_some()),
            has_address: routine.is_some_and(|routine| routine.has_address),
            home,
            homes,
            name: input(fields.name, "The start of the instruction, if this is empty", window, cx),
            prompt,
            kind: when.kind,
            kinds,
            time: input(when.time, "09:00", window, cx),
            days: when.days,
            minute: input(when.minute.to_string(), "0", window, cx),
            date,
            custom: input(when.custom, "0 9 1 * *", window, cx),
            deliver: fields.deliver,
            wanted: None,
            targets: Vec::new(),
            places,
            asking: Task::ready(()),
            skills: fields.skills,
            model: fields.model,
            offers: Offers::default(),
            filled: None,
            untouched: None,
            is_saving: false,
            error: None,
            is_uncertain: false,
            is_without_zone: false,
        };
        form.remember_draft(cx);
        form
    }

    fn draft(&self, cx: &gpui::App) -> Draft {
        Draft {
            name: self.name.read(cx).value(),
            prompt: self.instruction(cx),
            schedule: self.schedule(cx),
            skills: self.skills.clone(),
        }
    }

    /// Takes what is in the form now for what the user didn't touch.
    pub(super) fn remember_draft(&mut self, cx: &gpui::App) {
        self.untouched = self.old.is_none().then(|| self.draft(cx));
    }

    /// Whether a template would replace something of the user.
    pub(super) fn has_own_draft(&self, cx: &gpui::App) -> bool {
        self.untouched.as_ref() != Some(&self.draft(cx))
    }

    pub(super) fn instruction(&self, cx: &gpui::App) -> SharedString {
        self.prompt.read(cx).value()
    }

    pub(super) fn set_instruction(&self, text: String, window: &mut Window, cx: &mut Context<RoutineView>) {
        self.prompt.update(cx, |prompt, cx| prompt.set_value(text, window, cx));
    }

    pub(super) fn set_name(&self, text: String, window: &mut Window, cx: &mut Context<RoutineView>) {
        self.name.update(cx, |name, cx| name.set_value(text, window, cx));
    }

    /// Sends the results there, if the profile offers it.
    pub(super) fn want_place(&mut self, place: Option<String>) {
        self.wanted = place;
    }

    /// Shows this schedule in the fields.
    pub(super) fn set_schedule(
        &mut self,
        schedule: &Simple,
        window: &mut Window,
        cx: &mut Context<RoutineView>,
    ) {
        let when = When::new(schedule);
        (self.kind, self.days) = (when.kind, when.days);
        self.kinds.update(cx, |kinds, cx| kinds.set_selected_value(&when.kind, window, cx));
        for (field, text) in
            [(&self.time, when.time), (&self.minute, when.minute.to_string()), (&self.custom, when.custom)]
        {
            field.update(cx, |field, cx| field.set_value(text, window, cx));
        }
        if let Some(date) = when.date {
            self.date.update(cx, |field, cx| field.set_date(date, window, cx));
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<RoutineView>) {
        self.name.update(cx, |name, cx| name.focus(window, cx));
    }

    /// The schedule in the fields, or what is missing.
    pub(super) fn schedule(&self, cx: &gpui::App) -> Result<Simple, &'static str> {
        let time = parse_clock(&self.time.read(cx).value()).ok_or("Enter a time, such as 09:00.");
        match self.kind {
            Kind::Daily => time.map(|(hour, minute)| Simple::Daily { hour, minute }),
            Kind::Weekly if !self.days.contains(&true) => Err("Choose at least one day."),
            Kind::Weekly => time.map(|(hour, minute)| Simple::Weekly { days: self.days, hour, minute }),
            Kind::Hourly => {
                let minute = self.minute.read(cx).value().trim().parse().ok().filter(|minute| *minute < 60);
                minute.map(|minute| Simple::Hourly { minute }).ok_or("Enter a minute from 0 to 59.")
            }
            Kind::Once => {
                let Date::Single(Some(date)) = self.date.read(cx).date() else { return Err("Choose a day.") };
                let (hour, minute) = time?;
                Ok(Simple::Once(DateTime::from_parts(date, clock_time(hour, minute))))
            }
            Kind::Custom => match self.custom.read(cx).value().trim() {
                "" => Err("Enter when it runs."),
                text => Ok(Simple::Custom(text.to_owned())),
            },
        }
    }

    /// Whose clock the fields are for. A single point in time is always for the one of the user.
    fn zone<'a>(&'a self, user: &'a TimeZone) -> &'a TimeZone {
        if self.kind == Kind::Once { user } else { &self.clock.zone }
    }

    /// Whether Hermes would follow the clock of its machine, since it can't be told which one the user means.
    fn lacks_zone(&self, schedule: Option<&Schedule>, user: &TimeZone) -> bool {
        let is_clock = schedule.is_none_or(Schedule::is_clock);
        self.needs_zone && is_clock && (self.is_without_zone || user.iana_name().is_none())
    }

    /// What goes to Hermes, or what is missing.
    fn fields(&self, user: &TimeZone, cx: &gpui::App) -> Result<Fields, &'static str> {
        let name = self.name.read(cx).value().split_whitespace().collect::<Vec<_>>().join(" ");
        let prompt = self.prompt.read(cx).value().trim().to_owned();
        let old = self.old.as_ref();
        if self.lacks_answer(cx) {
            return Err("Fill in what the template asks for.");
        }
        // A skill or a script can be enough, for a routine that is there already without an instruction.
        let is_enough =
            |old: &Fields| old.prompt.is_empty() && (old.skills.is_empty() || !self.skills.is_empty());
        if prompt.is_empty() && !old.is_some_and(is_enough) {
            return Err("Write what Hermes should do.");
        }
        let schedule = self.schedule(cx)?;
        let text = match old {
            Some(old) if schedule == self.first => old.schedule.clone(),
            _ => {
                let parsed = Schedule::parse(&schedule.text(user));
                let is_past = !self.lacks_zone(parsed.as_ref(), user)
                    && parsed.is_some_and(|parsed| {
                        is_once(&parsed) && parsed.next(Timestamp::now(), self.zone(user)).is_none()
                    });
                if is_past {
                    return Err("This is in the past.");
                }
                schedule.text(user)
            }
        };
        let is_clock = Schedule::parse(&text).is_none_or(|schedule| schedule.is_clock());
        let zone = user.iana_name().filter(|_| self.needs_zone && is_clock && !self.is_without_zone);
        // Spaces that were there already are no change.
        let name = match old {
            Some(old) if old.name.split_whitespace().eq(name.split_whitespace()) => old.name.clone(),
            _ => name,
        };
        Ok(Fields {
            name,
            prompt,
            schedule: text,
            deliver: self.deliver.clone(),
            zone: zone.map(str::to_owned),
            skills: self.skills.clone(),
            model: self.model.clone(),
        })
    }

    /// Whether there is something that would be lost.
    pub fn is_dirty(&self, user: &TimeZone, cx: &gpui::App) -> bool {
        if self.is_saving {
            return true;
        }
        let Some(old) = &self.old else {
            let has_text = !self.name.read(cx).value().trim().is_empty();
            let has_choice = !self.skills.is_empty() || self.model.is_some();
            return has_text || has_choice || !self.prompt.read(cx).value().trim().is_empty();
        };
        // What isn't complete yet was changed.
        self.fields(user, cx).map_or(true, |fields| fields.changes(old).is_some())
    }

    /// Says in plain words when it will run. The `routine` is as Hermes has it, if it is there already.
    fn preview(&self, routine: Option<&Routine>, user: &TimeZone, cx: &gpui::App) -> String {
        let schedule = match self.schedule(cx) {
            Ok(schedule) => schedule,
            Err(missing) => return missing.into(),
        };
        let now = Timestamp::now();
        // With the same schedule, Hermes keeps the next run, too.
        let is_same = schedule == self.first;
        let known = routine.filter(|routine| is_same || routine.state == State::Paused);
        let known = known.map(|routine| format!("Next run: {}", routine.next_in_words(now, user)));
        let Some(schedule) = Schedule::parse(&schedule.text(user)) else {
            let next = match self.lacks_zone(None, user) {
                _ if is_same && known.is_some() => known.unwrap_or_default(),
                true => "Hermes checks it when you save, and follows the clock of its machine".into(),
                false => "Hermes checks it when you save".into(),
            };
            return format!("This app can't read that. {next}.");
        };
        let words = schedule.words(user).unwrap_or_else(|| "As you wrote it".into());
        let lacks_zone = self.lacks_zone(Some(&schedule), user);
        let whose = match &self.clock.name {
            _ if lacks_zone => ", by the clock of the machine with Hermes".into(),
            Some(name) if schedule.is_clock() => format!(", {name}"),
            _ => String::new(),
        };
        let zone = self.zone(user);
        let next = match routine {
            Some(routine) => routine.next_after(Change::Schedule(&schedule, zone), now),
            None => schedule.next(now, zone),
        };
        let next = match next {
            _ if known.is_some() => known.unwrap_or_default(),
            _ if lacks_zone => "The next run isn't known here".into(),
            Some(next) if next <= now => "Its last run failed, so it may run as soon as you save this".into(),
            Some(next) => format!("Next run: {} ({})", when(next, now, user), until(next, now)),
            None if is_once(&schedule) => "This is in the past".into(),
            None => "It would never run".into(),
        };
        format!("{words}{whose}. {next}.")
    }
}

fn clock_time(hour: usize, minute: usize) -> Time {
    Time::new(hour as i8, minute as i8, 0, 0).unwrap_or_default()
}

/// A part of the form, below what it is called.
pub(super) fn field(label: impl Into<SharedString>, theme: Theme) -> Div {
    let label = div().text_xs().text_color(theme.muted).child(label.into());
    div().flex().flex_col().gap_1().child(label)
}

pub(super) fn hint(text: SharedString, theme: Theme) -> Div {
    div().text_xs().text_color(theme.muted).child(text)
}

impl RoutineView {
    pub(super) fn change_form(&mut self, change: impl FnOnce(&mut Form)) {
        if let Some(form) = &mut self.form {
            change(form);
            form.error = None;
        }
    }

    /// Asks where the results can go, and offers that.
    pub(super) fn ask_targets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.offer_places(window, cx);
        let Some(form) = &mut self.form else { return };
        let Some((machine, profile)) = form.home.clone() else { return };
        let asking = self.routines.update(cx, |routines, cx| routines.targets(&machine, &profile, cx));
        form.asking = cx.spawn_in(window, async move |this, cx| {
            let targets = asking.await;
            this.update_in(cx, |this, window, cx| {
                this.change_targets(targets);
                this.offer_places(window, cx);
            })
            .ok();
        });
    }

    fn change_targets(&mut self, targets: Vec<Target>) {
        if let Some(form) = &mut self.form {
            form.targets = targets;
        }
    }

    pub(super) fn offer_places(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        let machine = form.home.as_ref().map(|(machine, _)| machine.clone());
        let has_inbox = machine.is_some_and(|machine| self.routines.read(cx).has_inbox(&machine, cx));
        // Hermes doesn't say that it has one, and refuses it for scripts.
        let mut ids: Vec<SharedString> = Vec::new();
        ids.extend((has_inbox && !form.is_script).then(|| INBOX.into()));
        ids.push(NOWHERE.into());
        ids.extend(form.targets.iter().map(|target| target.id.clone()));
        if let Some(wanted) = form.wanted.take_if(|wanted| ids.iter().any(|id| *id == **wanted)) {
            form.deliver = wanted;
        }
        if form.old.is_none() && !ids.iter().any(|id| *id == *form.deliver) {
            form.deliver = ids[0].to_string();
        }
        // A place that this app doesn't know stays, or several of them.
        if !ids.iter().any(|id| *id == *form.deliver) {
            ids.push(form.deliver.clone().into());
        }
        let all =
            ids.into_iter().map(|id| Choice { title: target_name(&id, &form.targets).into(), value: id });
        let (all, current) = (SearchableVec::new(all.collect::<Vec<_>>()), form.deliver.clone().into());
        form.places.update(cx, |places, cx| {
            places.set_items(all, window, cx);
            places.set_selected_value(&current, window, cx);
        });
        cx.notify();
    }

    /// Sends what the user filled in. If that may start a run, which costs money, the user is asked before.
    pub(super) fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let user = self.routines.read(cx).zone.clone();
        let schedule = self.form.as_ref().and_then(|form| {
            let text = form.fields(&user, cx).ok()?.schedule;
            Schedule::parse(&text).filter(|_| form.old.as_ref().is_some_and(|old| old.schedule != text))
        });
        let routine = self.routines.read(cx).routine(&self.key);
        let title = routine.zip(schedule).and_then(|(routine, schedule)| {
            let change = Change::Schedule(&schedule, &user);
            routine.starts_at_once(change, Timestamp::now()).then(|| routine.title.clone())
        });
        let Some(title) = title else { return self.send(false, cx) };
        let text =
            format!("The last run of “{title}” failed. With this schedule, Hermes may run it again at once.");
        let view = cx.entity();
        ask::confirm("Save and maybe run now?", text, "Save", window, cx, move |cx| {
            view.update(cx, |this, cx| this.send(true, cx));
        });
    }

    fn send(&mut self, can_run: bool, cx: &mut Context<Self>) {
        let user = self.routines.read(cx).zone.clone();
        let Some(form) = &mut self.form else { return };
        let Ok(fields) = form.fields(&user, cx) else { return };
        if form.is_saving {
            return;
        }
        let Some(old) = &form.old else { return self.make(fields, cx) };
        let Some(changes) = fields.changes(old) else { return self.close_form(cx) };
        form.is_saving = true;
        form.error = None;
        cx.notify();
        let key = self.key.clone();
        let saving = self.routines.update(cx, |routines, cx| routines.save(&key, changes, can_run, cx));
        cx.spawn(async move |this, cx| {
            let result = saving.await;
            this.update(cx, |this, cx| match (result, &mut this.form) {
                (Ok(()), _) => this.close_form(cx),
                (Err(error), Some(form)) => {
                    form.is_saving = false;
                    form.error = Some(match error.contains("Unknown timezone") {
                        true => {
                            form.is_without_zone = true;
                            "Hermes doesn't know your time zone. If you save it now, it runs by the clock of its \
                             machine."
                                .into()
                        }
                        false => format!("Couldn't save it. {error}").into(),
                    });
                    cx.notify();
                }
                (Err(_), None) => {}
            })
            .ok();
        })
        .detach();
    }

    fn make(&mut self, fields: Fields, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        let Some((machine, profile)) = form.home.clone() else { return };
        form.is_saving = true;
        form.error = None;
        cx.notify();
        let creating =
            self.routines.update(cx, |routines, cx| routines.create(&machine, &profile, &fields, cx));
        cx.spawn(async move |this, cx| {
            let created = creating.await;
            this.update(cx, |this, cx| {
                let Some(form) = &mut this.form else { return };
                form.is_saving = false;
                form.is_uncertain = false;
                form.error = Some(match created {
                    Created::Done { id, problem, .. } => {
                        (this.key.machine, this.key.profile, this.key.id) = (machine, profile, id);
                        this.warning = problem.map(|problem| {
                            format!("Hermes saved it, but it won't run on its own yet. {problem}").into()
                        });
                        this.close_form(cx);
                        this.follow(cx);
                        return cx.emit(RoutineEvent::Created);
                    }
                    Created::NoZone => {
                        form.is_without_zone = true;
                        "Hermes doesn't know your time zone. If you create it now, it runs by the clock of its \
                         machine."
                            .into()
                    }
                    Created::Refused(why) => format!("Couldn't create it. {why}").into(),
                    Created::Unknown(why) => {
                        form.is_uncertain = true;
                        format!("{why} It may be there already. Look at the list before you create it again.")
                            .into()
                    }
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.close_form(cx);
        if self.key.is_new() {
            cx.emit(RoutineEvent::Cancelled);
        }
    }

    pub(super) fn close_form(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        cx.emit(RoutineEvent::Changed);
        cx.notify();
    }

    fn day_buttons(&self, form: &Form, cx: &mut Context<Self>) -> Div {
        // Monday comes first for the reader, and Sunday for cron.
        let days = (1..8).map(|day| day % 7).map(|day| {
            let button = Button::new(("day", day)).small().outline().label(&WEEKDAYS[day][..3]);
            button
                .tooltip(WEEKDAYS[day])
                .selected(form.days[day])
                .toggled(form.days[day])
                .disabled(form.is_saving)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.change_form(|form| form.days[day] = !form.days[day]);
                    cx.notify();
                }))
        });
        div().flex().flex_wrap().gap_1().children(days.collect::<Vec<_>>())
    }

    /// The fields for when it runs.
    fn schedule_fields(&self, form: &Form, cx: &mut Context<Self>) -> Div {
        let short = |input: &Entity<InputState>| {
            div()
                .flex_none()
                .w(rems(5.))
                .max_w_full()
                .child(Input::new(input).small().disabled(form.is_saving))
        };
        let word = |text: &'static str| div().flex_none().child(text);
        let line = div().flex().flex_wrap().items_center().gap_2();
        let kinds = Select::new(&form.kinds).small().disabled(form.is_saving);
        let line = line.child(div().flex_none().w(rems(10.)).max_w_full().child(kinds));
        match form.kind {
            Kind::Daily => line.child(word("at")).child(short(&form.time)),
            Kind::Weekly => line.child(word("at")).child(short(&form.time)).child(self.day_buttons(form, cx)),
            Kind::Hourly => line.child(word("at minute")).child(short(&form.minute)),
            Kind::Once => {
                let date = DatePicker::new(&form.date).small().disabled(form.is_saving);
                line.child(word("on"))
                    .child(div().flex_none().w(rems(11.)).max_w_full().child(date))
                    .child(word("at"))
                    .child(short(&form.time))
            }
            Kind::Custom => {
                let custom = Input::new(&form.custom).small().disabled(form.is_saving);
                line.child(div().flex_1().flex_basis(rems(10.)).min_w_0().child(custom))
            }
        }
    }

    pub(super) fn draw_form(&self, form: &Form, theme: Theme, cx: &mut Context<Self>) -> Div {
        let user = self.routines.read(cx).zone.clone();
        let is_new = form.old.is_none();
        let (field, hint) = (|label| field(label, theme), |text| hint(text, theme));
        let routine = self.routines.read(cx).routine(&self.key);
        let preview = form.preview(routine, &user, cx);
        let examples = (form.kind == Kind::Custom).then(|| {
            hint(
                "Also “every 30m”, “weekdays at 9am”, “in 2h” or a cron expression, such as “0 9 1 * *”."
                    .into(),
            )
        });
        let prompt = match form.is_script {
            true => field("Instruction").child(hint(
                "This routine runs a script and asks no agent, so there is no instruction.".into(),
            )),
            false => field("Instruction").child(Textarea::new(&form.prompt).disabled(form.is_saving)),
        };
        let is_shown = |label: &str| match label {
            "Skills" => form.shows_skills(),
            "Model" => form.shows_model(),
            _ => false,
        };
        let keeps = self.routines.read(cx).routine(&self.key).map(|routine| {
            let names = routine.extras.iter().filter(|(label, _)| !is_shown(label));
            names.map(|(label, _)| label.to_lowercase()).collect::<Vec<_>>()
        });
        let keeps = keeps.filter(|names| !names.is_empty()).map(|names| {
            hint(format!("What this form doesn't show stays as it is: {}.", names.join(", ")).into())
        });
        let missing = form.fields(&user, cx).err();
        let has_home = form.home.is_some();
        let schedule = form.schedule(cx).ok().map(|schedule| Schedule::parse(&schedule.text(&user)));
        let lacks_zone = schedule.is_some_and(|schedule| form.lacks_zone(schedule.as_ref(), &user));
        let label = match (form.is_saving, is_new, form.is_uncertain || lacks_zone) {
            (true, true, _) => "Creating…",
            (true, false, _) => "Saving…",
            (false, true, false) => "Create routine",
            (false, true, true) => "Create anyway",
            (false, false, true) => "Save anyway",
            (false, false, false) => "Save",
        };
        let can_save = missing.is_none() && has_home && !form.is_saving;
        let save = Button::new("save-routine").small().primary().label(label).disabled(!can_save);
        let cancel = Button::new("cancel-routine").small().outline().label("Cancel").disabled(form.is_saving);
        // The preview says what is wrong with the schedule.
        let missing = missing.filter(|missing| form.schedule(cx).err() != Some(*missing));
        column()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(match is_new {
                        true => "New routine",
                        false => "Edit routine",
                    }))
                    .children(is_new.then(|| self.templates_button(form, cx)).flatten()),
            )
            .when(is_new, |page| {
                let homes = Select::new(&form.homes).small().placeholder("Profile").disabled(form.is_saving);
                page.child(field("Profile").child(div().max_w(rems(20.)).child(homes)))
            })
            .child(field("Name").child(Input::new(&form.name).small().disabled(form.is_saving)))
            .children(self.questions(form, false, theme, cx))
            .child(prompt)
            .children(self.questions(form, true, theme, cx))
            .child(
                field("When")
                    .child(self.schedule_fields(form, cx))
                    .child(hint(preview.into()))
                    .children(examples),
            )
            .child(field("Results go to").child(
                div().max_w(rems(20.)).child(Select::new(&form.places).small().disabled(form.is_saving)),
            ))
            .children(form.shows_model().then(|| self.model_field(form, theme, cx)))
            .children(form.shows_skills().then(|| self.skills_field(form, theme, cx)))
            .children(keeps)
            .children(form.error.clone().map(|error| div().text_color(theme.error).child(error)))
            .child(
                div()
                    .flex()
                    // In a narrow tile, what doesn't fit beside the buttons goes below.
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(save.on_click(cx.listener(|this, _, window, cx| this.save(window, cx))))
                    .child(cancel.on_click(cx.listener(|this, _, _, cx| this.cancel(cx))))
                    .children(form.is_saving.then(|| loader(12., theme.accent)))
                    .children(
                        missing.map(|missing| hint(missing.into()).flex_1().flex_basis(rems(7.)).min_w_0()),
                    ),
            )
    }
}
