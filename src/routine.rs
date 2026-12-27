//! A single routine in a tile: what it does, when, and what came of it. It has no state of its own about the
//! routine, which is in the list.

mod choices;
mod form;
mod picker;
mod template;

use self::form::Form;
use crate::{
    ago::{now, when},
    ask,
    chat::{ChatRef, Status, card, column, elapsed, failure},
    routines::RoutineKey,
    routines::{
        Presence, RoutineRef, Routines,
        due::Change,
        job::{Outcome, Routine, Run, State, target_name},
    },
    theme::{Theme, icon_slot, loader, profile_hue, selectable, title_tooltip},
};
use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight, SharedString, Task, Window, div,
    prelude::*, rems,
};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
};
use jiff::Timestamp;
use std::time::{Duration, Instant};

/// How many runs are read at first, and if the user wants more.
const FEW_RUNS: usize = 20;
const MORE_RUNS: usize = 50;

/// How long “Run now” takes no click after “Stop” left its place, so that a click meant for “Stop” starts nothing.
const SETTLE: Duration = Duration::from_millis(1500);
/// “Stop”, “Stopping…” and “Run now” are at least this wide, in rems, so that the buttons beside them stay put.
const RUN_WIDTH: f32 = 6.;

// The page goes by the width of its tile: what doesn't have this much space, in rems, goes on a line of its own.
/// The name of a detail, and the least that its value has beside it.
const LABEL_WIDTH: f32 = 8.;
const VALUE_WIDTH: f32 = 9.;
/// The time of a run, and the least that its text has beside it.
const TIME_WIDTH: f32 = 10.;
const REST_WIDTH: f32 = 5.5;

/// The place that “Stop” and “Run now” share.
#[derive(Default)]
struct RunPlace {
    has_stop: bool,
    stop_left: Option<Instant>,
}

impl RunPlace {
    /// Takes note of what is there now. Says whether “Stop” has just left.
    fn see(&mut self, has_stop: bool, now: Instant) -> bool {
        let has_left = self.has_stop && !has_stop;
        self.has_stop = has_stop;
        if has_left {
            self.stop_left = Some(now);
        }
        has_left
    }

    fn is_settling(&self, now: Instant) -> bool {
        self.stop_left.is_some_and(|left| now.saturating_duration_since(left) < SETTLE)
    }
}

pub enum RoutineEvent {
    /// Its tab looks different now.
    Changed,
    /// Hermes made the new routine, which now has a key.
    Created,
    /// The user doesn't want a new one after all.
    Cancelled,
    /// The user wants to see the chat of a run.
    Open(ChatRef),
}

pub struct RoutineView {
    /// The id is empty for a new routine that Hermes doesn't have yet.
    pub key: RoutineKey,
    title: SharedString,
    routines: Entity<Routines>,
    /// The user changes the routine, or makes one.
    form: Option<Form>,
    focus: FocusHandle,
    runs: Vec<Run>,
    /// How many of them were asked for.
    limit: usize,
    /// They were read at least once.
    has_runs: bool,
    runs_error: Option<SharedString>,
    reading: Option<Task<()>>,
    /// The last run when they were read.
    latest: Option<String>,
    is_connected: bool,
    status: Status,
    run_place: RunPlace,
    /// Draws the page again once “Run now” takes a click, since nothing else may.
    settling: Option<Task<()>>,
    /// What Hermes said when it made the routine.
    warning: Option<SharedString>,
}

impl EventEmitter<RoutineEvent> for RoutineView {}

impl RoutineView {
    pub fn new(
        routine: RoutineRef,
        routines: Entity<Routines>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&routines, |this, _, cx| this.follow(cx)).detach();
        let mut this = Self {
            key: routine.routine,
            title: routine.title,
            routines,
            form: None,
            focus: cx.focus_handle(),
            runs: Vec::new(),
            limit: FEW_RUNS,
            has_runs: false,
            runs_error: None,
            reading: None,
            latest: None,
            is_connected: false,
            status: Status::Idle,
            run_place: RunPlace::default(),
            settling: None,
            warning: None,
        };
        if this.key.is_new() {
            let home = this.routines.read(cx).usual_home(cx);
            this.form = Some(Form::new(None, home, &this.routines, window, cx));
            this.ask_targets(window, cx);
            this.ask_choices(cx);
        }
        this.follow(cx);
        this
    }

    pub fn title(&self) -> &SharedString {
        &self.title
    }

    pub fn status(&self) -> Status {
        self.status
    }

    pub fn to_ref(&self) -> RoutineRef {
        RoutineRef { routine: self.key.clone(), title: self.title.clone() }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.form {
            Some(form) => form.focus(window, cx),
            None => window.focus(&self.focus, cx),
        }
    }

    /// Whether the user wrote something that isn't in Hermes yet.
    pub fn is_dirty(&self, cx: &gpui::App) -> bool {
        self.form.as_ref().is_some_and(|form| form.is_dirty(&self.routines.read(cx).zone, cx))
    }

    /// Takes over what the list knows now.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let routines = self.routines.read(cx);
        let is_connected = routines.is_connected(&self.key.machine);
        let is_back = is_connected && !self.is_connected;
        self.is_connected = is_connected;
        let is_starting = routines.is_starting(&self.key);
        let routine = routines.routine(&self.key);
        let has_stop = routine.map(|it| it.stoppable.is_some());
        let known = routine.map(|it| (it.title.clone(), it.is_running, it.latest.clone()));
        let is_running = is_starting || known.as_ref().is_some_and(|(_, is_running, _)| *is_running);
        let status = if is_running { Status::Working } else { Status::Idle };
        let title = known.as_ref().map(|(title, ..)| title.clone()).unwrap_or_else(|| self.title.clone());
        if self.title != title || self.status != status {
            (self.title, self.status) = (title, status);
            cx.emit(RoutineEvent::Changed);
        }
        self.reconnect_choices(cx);
        if has_stop.is_some_and(|has_stop| self.run_place.see(has_stop, Instant::now())) {
            self.settling = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SETTLE).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            }));
        }
        if let Some((.., latest)) = known {
            let is_new = self.latest.as_ref() != Some(&latest);
            if is_new || is_back && self.runs_error.is_some() {
                self.latest = Some(latest);
                self.read_runs(cx);
            }
        }
        cx.notify();
    }

    fn read_runs(&mut self, cx: &mut Context<Self>) {
        let (key, limit) = (self.key.clone(), self.limit);
        let reading = self.routines.update(cx, |routines, cx| routines.runs(&key, limit, cx));
        self.runs_error = None;
        self.reading = Some(cx.spawn(async move |this, cx| {
            let result = reading.await;
            this.update(cx, |this, cx| {
                this.reading = None;
                match result {
                    Ok(runs) => (this.runs, this.has_runs) = (runs, true),
                    Err(error) => this.runs_error = Some(error),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(routine) = self.routines.read(cx).routine(&self.key).cloned() else { return };
        let home = Some((self.key.machine.clone(), self.key.profile.clone()));
        self.form = Some(Form::new(Some(&routine), home, &self.routines, window, cx));
        self.ask_targets(window, cx);
        self.ask_choices(cx);
        self.focus(window, cx);
        cx.notify();
    }

    /// Pauses the routine or lets it go on. If that may start a run, which costs money, the user is asked before.
    fn switch(&self, is_paused: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (routines, key) = (self.routines.clone(), self.key.clone());
        let routine = routines.read(cx).routine(&key);
        let starts = |it: &&Routine| !is_paused && it.starts_at_once(Change::Resume, Timestamp::now());
        let Some(routine) = routine.filter(starts) else {
            return routines.update(cx, |routines, cx| routines.switch(&key, is_paused, false, cx));
        };
        let text = format!(
            "“{}” was due while it was paused, or its last run failed. When it goes on, Hermes may run it at once.",
            routine.title
        );
        ask::confirm("Resume and maybe run now?", text, "Resume", window, cx, move |cx| {
            routines.update(cx, |routines, cx| routines.switch(&key, false, true, cx));
        });
    }

    fn delete(&self, routine: &Routine, window: &mut Window, cx: &mut Context<Self>) {
        let mut text =
            format!("“{}” won't run again, and what Hermes kept of its runs is lost.", routine.title);
        text.push_str(" The chats of its runs stay.");
        if self.status == Status::Working {
            text.push_str(" It runs now, and this stops it.");
        }
        let (routines, key) = (self.routines.clone(), self.key.clone());
        ask::confirm("Delete this routine?", text, "Delete", window, cx, move |cx| {
            routines.update(cx, |routines, cx| routines.delete(&key, cx));
        });
    }

    /// Takes the place of “Run now” while Hermes has a run that it can stop.
    fn stop_button(&self, routine: &Routine, cx: &mut Context<Self>) -> Option<Button> {
        let run = routine.stoppable.clone()?;
        let routines = self.routines.read(cx);
        let is_stopping = routines.is_stopping(&self.key, &run);
        let is_busy = routines.is_changing(&self.key) || !self.is_connected;
        let label = if is_stopping { "Stopping…" } else { "Stop" };
        let button = Button::new("stop").small().outline().min_w(rems(RUN_WIDTH)).label(label);
        let button = button.disabled(is_busy || is_stopping);
        let (is_last, title) = (routine.is_last_run, routine.title.clone());
        Some(button.on_click(cx.listener(move |this, _, window, cx| {
            let (routines, key, run) = (this.routines.clone(), this.key.clone(), run.clone());
            if !is_last {
                return routines.update(cx, |routines, cx| routines.stop(&key, run.clone(), cx));
            }
            let text = format!("This is the last run of “{title}”. If you stop it, the routine is finished and can't run again.");
            ask::confirm("Stop its last run?", text, "Stop", window, cx, move |cx| {
                routines.update(cx, |routines, cx| routines.stop(&key, run.clone(), cx));
            });
        })))
    }

    /// What can be done with the routine.
    fn buttons(&self, routine: &Routine, theme: Theme, cx: &mut Context<Self>) -> Div {
        let stop = self.stop_button(routine, cx);
        let routines = self.routines.read(cx);
        let is_busy = routines.is_changing(&self.key) || !self.is_connected;
        let is_running = self.status == Status::Working;
        let is_paused = routine.state == State::Paused;
        let is_finished = !routine.can_switch();
        let label = match (is_running, is_paused) {
            (true, _) => "Running…",
            // Hermes can't run it without that.
            (false, true) => "Resume and run now",
            (false, false) => "Run now",
        };
        let is_settling = self.run_place.is_settling(Instant::now());
        let run = Button::new("run").small().primary().min_w(rems(RUN_WIDTH)).label(label);
        let run = run.disabled(is_busy || is_running || is_settling);
        let run = run.on_click(cx.listener(|this, _, _, cx| {
            let key = this.key.clone();
            this.routines.update(cx, |routines, cx| routines.start(&key, cx));
        }));
        // Hermes refuses to run what is finished.
        let run = stop.or_else(|| (!is_finished).then_some(run));
        let switch = (!is_finished).then(|| {
            let button =
                Button::new("switch").small().outline().label(if is_paused { "Resume" } else { "Pause" });
            button
                .disabled(is_busy || routines.is_starting(&self.key))
                .on_click(cx.listener(move |this, _, window, cx| this.switch(!is_paused, window, cx)))
        });
        let edit = (!is_finished).then(|| {
            let button = Button::new("edit").small().outline().label("Edit").disabled(is_busy);
            button.on_click(cx.listener(|this, _, window, cx| this.edit(window, cx)))
        });
        let delete = Button::new("delete").small().outline().label("Delete").disabled(is_busy);
        let shown = routine.clone();
        let delete = delete.on_click(cx.listener(move |this, _, window, cx| this.delete(&shown, window, cx)));
        let why = is_finished.then(|| {
            let text = "It is over, and can't run or be changed any more. Make a new one to do it again.";
            div().text_xs().text_color(theme.muted).child(text)
        });
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .children(run)
            .children(switch)
            .children(edit)
            .child(delete)
            .children(why)
    }

    /// The title, and whose routine it is.
    fn head(&self, routine: &Routine, theme: Theme, cx: &mut Context<Self>) -> Div {
        let color = theme.tag(profile_hue(&self.key.profile));
        let machine = self.routines.read(cx).machine_name(&self.key.machine, cx);
        let state = match (self.status == Status::Working, routine.state) {
            (true, _) => "Running",
            (_, State::Paused) => "Paused",
            (_, State::Finished) => "Finished",
            (_, State::Scheduled) => "",
        };
        let state = (!state.is_empty()).then(|| {
            let line = div().flex().flex_none().items_center().gap_1();
            let line = line.text_color(if state == "Running" { theme.accent } else { theme.muted });
            line.when(state == "Running", |it| it.child(icon_slot().child(loader(12., theme.accent))))
                .child(state)
        });
        let about = div()
            .flex()
            // The state goes below, before the names are cut off.
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .gap_y_1()
            .text_xs()
            .children(machine.map(|it| div().min_w_0().truncate().text_color(theme.faint).child(it)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(self.key.profile.text()),
            )
            .children(state);
        let title = selectable("routine-title", self.title.to_string());
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(about)
    }

    /// Why it needs the user, and what didn't work.
    fn problems(&self, routine: &Routine, theme: Theme, cx: &mut Context<Self>) -> Vec<Div> {
        let mut problems = Vec::new();
        if let Some((issue, reason)) = routine.issue(Timestamp::now()).filter(|_| self.status == Status::Idle)
        {
            let reason = (!reason.is_empty()).then(|| {
                let reason = selectable("reason", reason.to_owned());
                // An error can be the whole output of a program.
                div().id("reason-box").max_h(rems(12.5)).overflow_y_scroll().child(reason)
            });
            let title = div().font_weight(FontWeight::SEMIBOLD).text_color(theme.error).child(issue.title());
            problems.push(card(theme.error).flex().flex_col().gap_1().child(title).children(reason));
        }
        let said = self.routines.read(cx).problem(&self.key).cloned();
        let close = |id: &'static str| Button::new(id).small().outline().label("OK");
        if let Some(said) = said {
            let close = close("close-problem").on_click(cx.listener(|this, _, _, cx| {
                let key = this.key.clone();
                this.routines.update(cx, |routines, cx| routines.dismiss(&key, cx));
            }));
            problems.push(failure(said, close, theme));
        }
        if let Some(warning) = self.warning.clone() {
            let close = close("close-warning").on_click(cx.listener(|this, _, _, cx| {
                this.warning = None;
                cx.notify();
            }));
            problems.push(failure(warning, close, theme));
        }
        problems
    }

    fn details(&self, routine: &Routine, theme: Theme, cx: &gpui::App) -> Div {
        let (now, user) = (Timestamp::now(), &self.routines.read(cx).zone);
        let mut rows: Vec<(&str, String)> = vec![("When", routine.words.to_string())];
        if let Some(name) = &routine.clock.name {
            rows.push(("Clock", format!("{name}, not yours. The times below are for your clock.")));
        }
        rows.push(("Next run", routine.next_in_words(now, user)));
        rows.push(("Last run", routine.last_in_words(now, user)));
        rows.push(("Results go to", target_name(&routine.deliver, &[])));
        rows.extend(routine.script.clone().map(|script| ("Script", script)));
        rows.extend(routine.extras.iter().cloned());
        let rows = rows.into_iter().enumerate().map(|(index, (label, value))| {
            let label =
                div().flex_none().w(rems(LABEL_WIDTH)).max_w_full().text_color(theme.muted).child(label);
            let value = selectable(("detail", index), value);
            let value = div().flex_1().flex_basis(rems(VALUE_WIDTH)).min_w_0().child(value);
            div().flex().flex_wrap().items_start().gap_x_2().child(label).child(value)
        });
        div().flex().flex_col().gap_1().children(rows)
    }

    fn run(&self, index: usize, run: &Run, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let user = &self.routines.read(cx).zone;
        let started_at = run.started_at.and_then(|start| Timestamp::from_second(start as i64).ok());
        let time = started_at.map(|start| when(start, Timestamp::now(), user)).unwrap_or_default();
        let outcome = run.outcome;
        let mark = icon_slot().map(|mark| match outcome {
            Some(Outcome::Running) => mark.child(loader(12., theme.accent)),
            Some(Outcome::Failed | Outcome::Interrupted | Outcome::Undelivered | Outcome::Missed) => {
                mark.child(Icon::new(IconName::TriangleAlert).xsmall().text_color(theme.warning))
            }
            Some(Outcome::Stopped) => mark.child(Icon::new(IconName::Minus).xsmall().text_color(theme.muted)),
            Some(Outcome::Done) => mark.child(Icon::new(IconName::Check).xsmall().text_color(theme.muted)),
            None => mark,
        });
        let is_running = outcome == Some(Outcome::Running);
        let preview = match (run.preview.is_empty(), is_running, outcome) {
            (false, ..) => run.preview.clone(),
            (true, true, _) => "Still running".into(),
            (true, _, Some(Outcome::Done) | None) => "Finished without an answer".into(),
            (true, ..) => SharedString::default(),
        };
        let said = outcome.filter(|it| !matches!(it, Outcome::Done | Outcome::Running)).map(Outcome::title);
        let took = match (is_running, run.took, run.started_at) {
            (true, _, Some(start)) => Some(elapsed(now() - start)),
            (_, Some(took), _) => Some(elapsed(took)),
            _ => None,
        };
        let about = match &run.chat {
            Some(_) => "Open its chat",
            None => "This run has no chat",
        };
        let tooltip = [time.clone(), said.unwrap_or_default().into(), preview.to_string(), about.into()];
        let tooltip = tooltip.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
        let color = if outcome.is_some_and(Outcome::is_bad) { theme.error } else { theme.muted };
        let rest = div()
            .flex_1()
            .flex_basis(rems(REST_WIDTH))
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .children(said.map(|said| div().min_w_0().truncate().text_xs().text_color(color).child(said)))
            .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme.muted).child(preview))
            .children(took.map(|took| div().flex_none().text_xs().text_color(theme.muted).child(took)));
        let texts = div()
            .flex_1()
            .min_w_0()
            .flex()
            // In a narrow tile, the time has a line of its own, so that it is always whole.
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .child(div().flex_basis(rems(TIME_WIDTH)).min_w_0().child(time))
            .child(rest);
        let row = div()
            .id(("run", index))
            .flex()
            .items_center()
            .gap_2()
            .min_h(rems(1.875))
            .px_2()
            .py_0p5()
            .rounded_md()
            .tooltip(title_tooltip(tooltip.into()))
            .child(mark)
            .child(texts);
        let Some(chat) = run.chat.clone() else { return row.into_any_element() };
        row.cursor_pointer()
            .hover(|style| style.bg(theme.hover))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(RoutineEvent::Open(chat.clone()))))
            .into_any_element()
    }

    fn history(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let title = div().flex().items_center().gap_2().child(heading("Runs"));
        let is_reading = self.reading.is_some();
        let title = title.children((is_reading && self.has_runs).then(|| loader(12., theme.muted)));
        let runs: Vec<_> =
            self.runs.iter().enumerate().map(|(index, run)| self.run(index, run, theme, cx)).collect();
        let error = self.runs_error.clone().filter(|_| self.is_connected).map(|error| {
            let retry = Button::new("retry-runs").small().outline().label("Try again");
            let retry = retry.on_click(cx.listener(|this, _, _, cx| this.read_runs(cx)));
            failure(format!("Couldn't read the runs. {error}").into(), retry, theme)
        });
        let nothing = match (self.has_runs, runs.is_empty()) {
            (true, true) => Some(div().text_color(theme.muted).child("No runs yet").into_any_element()),
            (false, _) if is_reading => Some(loader(16., theme.muted).into_any_element()),
            _ => None,
        };
        let more = (self.limit < MORE_RUNS && self.runs.len() >= self.limit).then(|| {
            let more = Button::new("more-runs").small().outline().label("Show more").disabled(is_reading);
            div().flex().child(more.on_click(cx.listener(|this, _, _, cx| {
                this.limit = MORE_RUNS;
                this.read_runs(cx);
            })))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(title)
            .children(error)
            .children(nothing)
            // The rows have a space around them for the pointer.
            .child(div().flex().flex_col().mx(rems(-0.5)).children(runs))
            .children(more)
    }

    fn page(&self, routine: &Routine, theme: Theme, cx: &mut Context<Self>) -> Div {
        let instruction = (!routine.prompt.is_empty()).then(|| {
            let text = selectable("instruction", routine.prompt.clone());
            let text = div().id("instruction-box").max_h(rems(20.)).overflow_y_scroll().child(text);
            let text = div().p_3().rounded_md().bg(theme.raised).child(text);
            div().flex().flex_col().gap_2().child(heading("Instruction")).child(text)
        });
        let offline = (!self.is_connected).then(|| {
            let line = div().flex().items_center().gap_2().text_xs().text_color(theme.muted);
            line.child(icon_slot().child(loader(12., theme.warning))).child("Not connected. Reconnecting…")
        });
        column()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.head(routine, theme, cx))
            // What comes and goes must not move the buttons away from under the pointer.
            .child(self.buttons(routine, theme, cx))
            .children(offline)
            .children(self.problems(routine, theme, cx))
            .child(self.details(routine, theme, cx))
            .children(instruction)
            .child(self.history(theme, cx))
    }
}

pub fn heading(text: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text.into())
}

impl Render for RoutineView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let routine = self.routines.read(cx).routine(&self.key).cloned();
        let center = || div().size_full().flex().flex_col().items_center().justify_center().gap_3().px_5();
        let page = match (&self.form, routine) {
            (Some(form), _) => Some(self.draw_form(form, theme, cx)),
            (None, Some(routine)) => Some(self.page(&routine, theme, cx)),
            (None, None) => None,
        };
        let content = match page {
            Some(page) => {
                let page = div().px_5().py_4().child(page);
                div().id("routine").size_full().overflow_y_scroll().child(page).into_any_element()
            }
            None if self.key.is_new() => div().into_any_element(),
            None => match self.routines.read(cx).presence(&self.key) {
                (Presence::Failed, error) => {
                    let retry = Button::new("retry").small().outline().label("Try again");
                    let retry = retry.on_click(cx.listener(|this, _, _, cx| {
                        let key = this.key.clone();
                        this.routines.update(cx, |it, cx| it.load(&key.machine, &key.profile, cx));
                    }));
                    let error = format!("Couldn't read the routine. {}", error.unwrap_or_default());
                    center()
                        .text_center()
                        .child(div().text_color(theme.error).child(error))
                        .child(retry)
                        .into_any_element()
                }
                (Presence::Gone, _) => {
                    let text = "Hermes doesn't have this routine any more.";
                    center().text_center().text_color(theme.muted).child(text).into_any_element()
                }
                (Presence::Offline, _) => center()
                    .text_color(theme.muted)
                    .child(loader(16., theme.warning))
                    .child("Not connected. Reconnecting…")
                    .into_any_element(),
                _ => center().child(loader(16., theme.muted)).into_any_element(),
            },
        };
        div().size_full().bg(theme.background).track_focus(&self.focus).child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{TEXT_SIZE, TEXT_SIZES};

    #[test]
    fn narrow_tiles_have_space_for_each_line() {
        // A rem is 16 pixels at the usual text size, and grows with it. The page has 1.25 of them at each side.
        let content = |tile: f32, text: u8| tile / (16. * f32::from(text) / f32::from(TEXT_SIZE)) - 2.5;
        let detail = LABEL_WIDTH + 0.5 + VALUE_WIDTH;
        // Three tiles beside each other in the usual window have the narrow page.
        assert!(content(260., TEXT_SIZE) < detail);
        // The narrowest tile with the largest text still has the space that a text asks for.
        assert!(content(220., *TEXT_SIZES.end()) >= REST_WIDTH);
        // Details and runs change at about the same width. A run has an icon and a space before its time.
        let run = 1. + 0.5 + TIME_WIDTH + 0.5 + REST_WIDTH;
        assert!((detail - run).abs() <= 0.5);
    }

    #[test]
    fn run_now_waits_after_stop_left() {
        let start = Instant::now();
        let later = |millis| start + Duration::from_millis(millis);
        let mut place = RunPlace::default();
        // A page that was just opened for a routine that doesn't run.
        assert!(!place.see(false, start) && !place.is_settling(start));
        assert!(!place.see(true, later(100)) && !place.is_settling(later(100)));
        assert!(place.see(false, later(5000)));
        assert!(place.is_settling(later(5000)) && place.is_settling(later(6499)));
        // More news don't make it wait longer.
        assert!(!place.see(false, later(6000)));
        assert!(!place.is_settling(later(6500)));
        // Each time that “Stop” leaves counts anew.
        place.see(true, later(7000));
        assert!(place.see(false, later(8000)) && place.is_settling(later(9000)));
    }
}
