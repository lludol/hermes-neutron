//! The line above the message that says what goes on besides the turn, and its list. Subagents and commands
//! in the background go on after the turn is over, and can be stopped here.

use super::{ChatEvent, ChatView, Loading, Phase, Status, cards::scroll_box, elapsed};
use crate::{
    ago::now,
    ask, gateway,
    ids::ChatId,
    theme::{Theme, beside_text, icon_slot, loader, stop_icon, subagent_icon, terminal_icon, title_tooltip},
    transcript::Event,
    work::{self, Counts, Job, Kind, Work},
};
use gpui::{Context, Div, Pixels, Rems, SharedString, Stateful, Task, Window, div, prelude::*, rems};
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
};
use serde_json::json;
use std::{collections::HashMap, time::Duration};

/// Several tools that end at nearly the same time read the lists once.
const READ_DELAY: Duration = Duration::from_millis(300);

/// Hermes doesn't say when a command ends, so it is asked as long as something runs: soon after a change, and
/// then less and less often, since its answer also has what the commands wrote.
const PAUSES: [u64; 3] = [5, 10, 20];

/// The pause after these. Hermes' overview of all chats says earlier when a command ends, if Hermes has one.
const LONG_PAUSE: u64 = 60;

/// How high a row of the list is, and how high the list can get before it scrolls.
const ROW: Rems = rems(1.75);
const MOST_LIST: Rems = rems(13.75);

/// The name in a row has at least this before there is space for a detail, such as the last tool.
const NAME: Rems = rems(8.);

/// What goes on in a chat besides its turn.
#[derive(Default)]
pub(super) struct Background {
    pub(super) work: Work,
    is_open: bool,
    /// What couldn't be stopped, and why.
    error: Option<(String, SharedString)>,
    /// Reads the lists, and again as long as something runs.
    reading: Option<Task<()>>,
    /// Hermes was asked and hasn't answered.
    is_asking: bool,
    /// Something changed meanwhile.
    asks_again: bool,
    /// What Hermes' overview said when the lists were last read because of it.
    compared: Option<Counts>,
    /// Something ran when the connection was lost, and Hermes didn't say since then what does.
    had_work: bool,
}

impl Background {
    pub(super) fn fold(&mut self) {
        self.is_open = false;
    }

    pub(super) fn status(&self) -> Status {
        match (self.work.count(Kind::Subagent), self.work.count(Kind::Command)) {
            (0, 0) => Status::Idle,
            (0, _) => Status::Running,
            _ => Status::Working,
        }
    }

    /// Whether something goes on, or did when that was last known.
    pub(super) fn may_work(&self) -> bool {
        self.had_work || self.status() != Status::Idle
    }

    /// Whether running times are shown.
    pub(super) fn is_timed(&self) -> bool {
        self.is_open && !self.work.is_empty()
    }

    /// How high the whole list is, if it is open.
    pub(super) fn list_height(&self) -> Rems {
        if self.is_open { ROW * self.work.jobs().len() as f32 } else { rems(0.) }
    }

    /// The connection is gone, and nobody says when something ends.
    pub(super) fn clear(&mut self) {
        *self = Self { is_open: self.is_open, had_work: self.may_work(), ..Self::default() };
    }
}

/// A line that says in a few words what a list has, and can also give a number. `is_open` says whether the list is
/// shown, if there is one to show.
pub(super) fn line_that_opens(
    id: &'static str,
    icon: impl IntoElement,
    text: SharedString,
    count: Option<String>,
    is_open: Option<bool>,
    theme: Theme,
) -> Stateful<Div> {
    let chevron = is_open.map(|is_open| if is_open { IconName::ChevronDown } else { IconName::ChevronRight });
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .h(rems(1.5))
        .px_2()
        .rounded_sm()
        .when(is_open.is_some(), |line| line.cursor_pointer().hover(|style| style.bg(theme.hover)))
        .child(icon_slot().child(icon))
        .child(div().flex_1().min_w_0().truncate().child(text))
        .children(count.map(|count| div().flex_none().child(count)))
        .children(chevron.map(|chevron| beside_text().child(Icon::new(chevron).xsmall())))
}

impl ChatView {
    /// Follows an event, and returns whether there is something else to show.
    pub(super) fn follow_work(&mut self, event: &Event, cx: &mut Context<Self>) -> bool {
        let had_jobs = !self.background.work.jobs().is_empty();
        let has_changed = self.background.work.apply(event, now());
        // The end of the first one can be lost, so from then on the lists are read.
        let is_first = !had_jobs && !self.background.work.jobs().is_empty();
        if is_first || work::is_hint(event) || self.background.work.finds_command(event) {
            self.read_work(cx);
        }
        self.work_changed();
        self.follow_subagent(event, cx);
        has_changed
    }

    /// Asks Hermes what runs, and goes on with that as long as something does.
    pub(super) fn read_work(&mut self, cx: &mut Context<Self>) {
        if self.background.is_asking {
            self.background.asks_again = true;
            return;
        }
        self.background.reading = Some(cx.spawn(async move |this, cx| {
            let mut pauses = PAUSES.iter();
            let mut pause = READ_DELAY;
            loop {
                cx.background_executor().timer(pause).await;
                let asked = this.update(cx, |this, _| {
                    let gateway = this.gateway.clone().filter(|_| !this.key.is_new())?;
                    this.background.is_asking = true;
                    Some((gateway, this.params(json!({})), this.background.work.moment()))
                });
                let Ok(Some((gateway, params, moment))) = asked else { return };
                let subagents = gateway.call("subagent.list", params.clone());
                let processes = gateway.call("process.list", params);
                let (subagents, processes) = futures::join!(subagents, processes);
                let next = this.update(cx, |this, cx| {
                    // An older Hermes doesn't know the lists, and then there are only the events.
                    let is_failure = |error: &anyhow::Error| !gateway::is_unknown(error);
                    let has_failed = subagents.as_ref().is_err_and(is_failure)
                        || processes.as_ref().is_err_and(is_failure);
                    let before = this.background.status();
                    let background = &mut this.background;
                    background.is_asking = false;
                    background.had_work &= has_failed;
                    let (subagents, processes) = (subagents.ok(), processes.ok());
                    let is_listed = subagents.is_some();
                    let has_changed =
                        background.work.read(subagents.as_ref(), processes.as_ref(), moment, now());
                    this.update_subagents(is_listed, cx);
                    if has_changed {
                        pauses = PAUSES.iter();
                        this.work_changed();
                        this.tick(cx);
                        cx.notify();
                    }
                    if this.background.status() != before {
                        // The list of chats and the tab show it too.
                        cx.emit(ChatEvent::Changed);
                    }
                    if std::mem::take(&mut this.background.asks_again) {
                        return Some(READ_DELAY);
                    }
                    let work = &this.background.work;
                    let last = if work.has_overview() { LONG_PAUSE } else { PAUSES[PAUSES.len() - 1] };
                    // After a failure, something may run that isn't known yet.
                    let pause = match pauses.next() {
                        Some(pause) if has_failed || !work.is_empty() => *pause,
                        None if !work.is_empty() => last,
                        _ => return None,
                    };
                    Some(Duration::from_secs(pause))
                });
                match next {
                    Ok(Some(next)) => pause = next,
                    _ => return,
                }
            }
        }));
    }

    /// Forgets what was about something that has ended.
    fn work_changed(&mut self) {
        let Background { work, is_open, error, .. } = &mut self.background;
        *is_open &= !work.jobs().is_empty();
        error.take_if(|(id, _)| !work.has(id));
    }

    /// Whether the chat doesn't know yet what Hermes' overview says about it.
    pub fn needs_overview(&self) -> bool {
        self.loading == Loading::Done && !self.background.work.has_overview()
    }

    /// Compares what is known with Hermes' overview of all chats. If something was missed, the lists are read
    /// again, but only once for the same difference. `read_work` goes on by itself if that fails.
    pub fn compare_work(&mut self, overview: &HashMap<ChatId, Counts>, cx: &mut Context<Self>) {
        let counts = overview.get(&self.session_id).or_else(|| overview.get(&self.key.id));
        let counts = counts.copied().unwrap_or_default();
        let before = self.background.status();
        if self.background.work.set_overview(counts) {
            self.work_changed();
            cx.notify();
        }
        if self.background.status() != before {
            cx.emit(ChatEvent::Changed);
        }
        if self.loading != Loading::Done || !self.background.work.differs() {
            self.background.compared = None;
        } else if self.background.compared.replace(counts) != Some(counts) {
            self.read_work(cx);
        }
    }

    /// Says what goes on besides the turn. A click shows the list.
    /// The list gets `most` high.
    pub(super) fn work_line(
        &self,
        most: Pixels,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let summary = SharedString::from(self.background.work.summary()?);
        let is_open = self.background.is_open;
        // As long as the lists can't be read, only the numbers are known.
        let has_list = !self.background.work.jobs().is_empty();
        let icon = match self.background.status() {
            Status::Working => loader(12., theme.accent).into_any_element(),
            _ => terminal_icon().xsmall().text_color(theme.accent).into_any_element(),
        };
        let line = line_that_opens("work", icon, summary, None, has_list.then_some(is_open), theme);
        let line = line.when(has_list, |line| {
            line.on_click(cx.listener(|this, _, _, cx| {
                this.background.is_open = !this.background.is_open;
                this.background.error = None;
                this.tick(cx);
                cx.notify();
            }))
        });
        let list = is_open.then(|| {
            let rows = self.background.work.jobs().iter().map(|job| self.job(job, theme, cx));
            let rows = rows.collect::<Vec<_>>();
            let most = most.min(MOST_LIST.to_pixels(window.rem_size()));
            // The bar is in the space at the edge of the message box, so that it covers no button.
            let list = scroll_box("jobs".into(), div().flex().flex_col().children(rows), -0.5, window, cx);
            div()
                .on_children_prepainted(self.follow_height(cx, |drawn, height| drawn.work = height))
                .child(list.max_h(most))
        });
        let error = self.background.error.clone().filter(|_| is_open);
        let error = error.map(|(_, error)| div().px_2().py_1().text_color(theme.error).child(error));
        let work = div().flex().flex_col().text_xs().text_color(theme.muted);
        Some(work.child(line).children(list).children(error))
    }

    fn job(&self, job: &Job, theme: Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let (icon, tooltip) = match job.kind {
            Kind::Subagent => (subagent_icon(), "Stop this subagent"),
            Kind::Command => (terminal_icon(), "Stop this command"),
        };
        let name = match (job.text.is_empty(), job.kind) {
            (false, _) => job.text.clone(),
            (true, Kind::Subagent) => "Subagent".into(),
            (true, Kind::Command) => "Command".into(),
        };
        let time = match job.started_at {
            _ if job.is_stopping => "Stopping".into(),
            Some(start) => elapsed(now() - start),
            None => "Waiting".into(),
        };
        let (detail, more) = match (job.kind, &job.last_tool) {
            (Kind::Command, _) if job.is_awaited => {
                (Some("Hermes waits".into()), "\nHermes goes on when this ends.".into())
            }
            (Kind::Command, _) => (Some("Just runs".into()), "\nHermes doesn't wait for this to end.".into()),
            (_, Some(tool)) => (Some(tool.clone()), format!("\nLast tool: {tool}")),
            (_, None) => (None, String::new()),
        };
        let whole = format!("{name}{more}");
        let code_font = (job.kind == Kind::Command).then(|| cx.theme().mono_font_family.clone());
        let stopped = job.clone();
        // An older Hermes can't stop a subagent before it starts, and doesn't list it then.
        let can_stop = self.is_live() && !job.is_stopping && (job.started_at.is_some() || job.is_listed);
        let stop = Button::new(SharedString::from(format!("stop-{}", job.id)))
            .xsmall()
            .ghost()
            .icon(stop_icon().text_color(if can_stop { theme.muted } else { theme.muted.opacity(0.4) }))
            .tooltip(tooltip)
            .disabled(!can_stop)
            .on_click(cx.listener(move |this, _, window, cx| this.ask_to_stop(&stopped, window, cx)));
        let opened = job.clone();
        let can_open = job.kind == Kind::Subagent && self.follow.can_open(job);
        div()
            .id(SharedString::from(format!("job-{}", job.id)))
            .when(can_open, |row| {
                row.cursor_pointer().on_click(
                    cx.listener(move |this, _, window, cx| this.toggle_subagent(&opened, window, cx)),
                )
            })
            .when(self.follow.is_open_for(&job.id), |row| row.bg(theme.raised))
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(ROW)
            .px_2()
            .rounded_sm()
            .hover(|style| style.bg(theme.hover))
            .child(icon_slot().child(icon.xsmall()))
            .child(
                // Without enough space for both, the detail goes to a second line, which isn't in view.
                div()
                    .flex_1()
                    .min_w_0()
                    .h(ROW)
                    .line_height(ROW)
                    .overflow_hidden()
                    .flex()
                    .flex_wrap()
                    .gap_x_2()
                    .child(
                        div()
                            .id("text")
                            .flex_grow(1.)
                            .flex_shrink(1.)
                            .flex_basis(NAME)
                            .min_w_0()
                            .truncate()
                            .text_color(theme.text)
                            .when_some(code_font, |text, font| text.font_family(font))
                            .tooltip(title_tooltip(whole.into()))
                            .child(name),
                    )
                    .children(
                        detail.map(|it: String| div().flex_none().max_w(rems(8.)).truncate().child(it)),
                    ),
            )
            .child(div().flex_none().line_height(ROW).child(time))
            // It lies in a row that opens on a click.
            .child(div().id("stop").flex_none().on_click(|_, _, cx| cx.stop_propagation()).child(stop))
    }

    /// What a subagent has found goes back to Hermes, which can send it off again. So only a command, which
    /// can't go on after this, asks first.
    fn ask_to_stop(&mut self, job: &Job, window: &mut Window, cx: &mut Context<Self>) {
        if job.kind == Kind::Subagent {
            return self.stop_job(job.id.clone(), job.kind, cx);
        }
        let text = format!(
            "This ends “{}”. It can't go on from there. Hermes isn't told, so it doesn't continue by itself.",
            job.text
        );
        let (this, id) = (cx.weak_entity(), job.id.clone());
        ask::confirm("Stop this command?", text, "Stop", window, cx, move |cx| {
            this.update(cx, |this, cx| this.stop_job(id.clone(), Kind::Command, cx)).ok();
        });
    }

    fn stop_job(&mut self, id: String, kind: Kind, cx: &mut Context<Self>) {
        // It may have ended while the question was there.
        let Some(gateway) = self.gateway.clone().filter(|_| self.background.work.has(&id)) else { return };
        self.background.work.set_stopping(&id, true);
        self.background.error = None;
        cx.notify();
        let (method, key) = match kind {
            Kind::Subagent => ("subagent.interrupt", "subagent_id"),
            Kind::Command => ("process.kill", "process_id"),
        };
        let mut params = self.params(json!({}));
        params[key] = id.as_str().into();
        cx.spawn(async move |this, cx| {
            let result = gateway.call(method, params).await;
            this.update(cx, |this, cx| {
                let problem = match (&result, kind) {
                    (Ok(answer), Kind::Subagent) => (answer["found"] != true)
                        .then(|| "Hermes can't stop this subagent. It ends when it is done.".to_owned()),
                    (Ok(answer), Kind::Command) => (answer["status"] == "error").then(|| {
                        let reason = answer["error"].as_str().unwrap_or_default();
                        format!("Can't stop the command. {reason}").trim_end().to_owned()
                    }),
                    // It isn't there any more, which the lists say too.
                    (Err(error), _) if error.to_string() == "process_not_found" => None,
                    (Err(error), _) => Some(format!("Can't confirm that it was stopped. {error}")),
                };
                if problem.is_some() {
                    this.background.work.set_stopping(&id, false);
                }
                // If it has ended meanwhile, the lists say so, and this goes too.
                this.background.error = problem.map(|problem| (id, problem.into()));
                this.read_work(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether the turn has just started or ended, after which something else may run.
    pub(super) fn turn_changed(&self, before: Phase) -> bool {
        let is_working = |phase| phase == Phase::Working;
        is_working(before) != is_working(self.transcript.phase)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window asks before it closes as long as something may run.
    #[test]
    fn remembers_that_something_ran_when_the_connection_was_lost() {
        let mut background = Background::default();
        background.clear();
        assert!(!background.may_work());
        background.work.set_overview(Counts { subagents: 1, ..Counts::default() });
        assert!(background.may_work());
        // Each try to connect again that fails clears it once more.
        for _ in 0..3 {
            background.clear();
            assert!(background.may_work() && background.status() == Status::Idle);
        }
    }
}
