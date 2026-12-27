//! What one subagent does now, in the place of the messages, and a box to correct it. What the user writes there goes to
//! the subagent only, and stays until Hermes has taken it.

use super::{
    ChatView,
    cards::{card_button, card_buttons},
    code, column, elapsed,
    entry::step_line,
};
use crate::{
    ago::now,
    find::Searched,
    gateway::{self, Refusal},
    preferences::Preferences,
    steps::{Change, Log, Outcome, Step},
    theme::{Theme, icon_slot, loader, message_box, selectable, subagent_icon, title_tooltip},
    transcript::{Event, list, one_line, string},
    work::Job,
};
use gpui::{
    AnyElement, AnyWindowHandle, App, Context, Div, Entity, FontWeight, Hsla, Rems, SharedString,
    StyleRefinement, Task, WeakEntity, Window, div, prelude::*, rems,
};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    input::{InputEvent, TextareaState},
    message_scroller::{MessageScroller, MessageScrollerState},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

/// Hermes is asked for new steps at most as often as this, if it said that there are some. It doesn't say so for all of
/// them, so it is also asked after `LONGEST` of these.
const PAUSE: Duration = Duration::from_secs(1);
const LONGEST: u32 = 5;

/// What wasn't drawn for so long isn't in view. While a subagent works, it is drawn every second.
const UNSEEN: Duration = Duration::from_secs(3);

/// In a tile lower than this, the list of what runs is folded when a subagent is opened, or its steps had no space.
const LOW: Rems = rems(32.);

/// How many of the newest messages of a subagent are searched for a correction.
const LOOKED_AT: usize = 200;

/// How many lines the box has at most.
const MOST_ROWS: usize = 5;

const TOO_OLD: &str = "Your Hermes is too old for this.";

/// What the user wrote to a subagent and Hermes doesn't have for sure, for when the chat is left.
pub struct Correction {
    job: Job,
    words: String,
    /// Hermes didn't answer, and may have it.
    is_unsure: bool,
}

/// The subagents that the user looked at, as long as there is something to keep of them.
#[derive(Default)]
pub(super) struct Follow {
    /// The one that is shown, by its id.
    open: Option<String>,
    subagents: HashMap<String, Subagent>,
    /// Hermes doesn't know the call.
    is_too_old: bool,
    /// Hermes has told which subagents there are.
    has_list: bool,
    /// Asks for new steps while they are in view.
    reading: Option<Task<()>>,
    /// Hermes said that the subagent did something.
    has_news: bool,
}

struct Subagent {
    /// What was known of it last.
    job: Job,
    end: Option<End>,
    log: Log,
    /// Hermes answered once.
    is_read: bool,
    /// The steps were read after the end, and nothing comes any more.
    is_final: bool,
    /// Why they couldn't be read.
    error: Option<SharedString>,
    /// The steps that show more, by their place.
    expanded: HashSet<usize>,
    scroller: Entity<MessageScrollerState>,
    steps: Entity<Steps>,
    drawn_at: Option<Instant>,
    input: Entity<TextareaState>,
    window: AnyWindowHandle,
    stage: Stage,
    /// What Hermes took so far.
    taken: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum End {
    /// It is over, and that is all that is known.
    Over,
    Done,
    Stopped,
    /// With the reason, if there is one.
    Failed(String),
}

/// What became of what the user wrote.
#[derive(Clone, Debug, PartialEq)]
enum Stage {
    Writing,
    Sending,
    Taken(Read),
    /// Hermes surely doesn't have it, and maybe said why.
    Refused(Option<String>),
    /// Nobody knows whether it arrived.
    Unsure(Unsure),
    /// It came too late, or the subagent ended before it read this.
    Missed,
}

impl Stage {
    /// Whether it can still turn out that the subagent didn't get this, or that it did.
    fn is_open(&self) -> bool {
        self.is_unsure() || *self == Self::Taken(Read::NotYet)
    }

    /// Whether the words in the box may have arrived.
    fn is_unsure(&self) -> bool {
        matches!(self, Self::Sending | Self::Unsure(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Read {
    NotYet,
    Yes,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Unsure {
    /// The app hasn't looked for it yet.
    New,
    Looking,
    /// The subagent has it not among its messages, but may still get it.
    NotFound,
    /// Hermes didn't say what the subagent has.
    Failed,
}

/// What the box has now, for its buttons and for the line below it.
#[derive(Clone, Copy, PartialEq)]
enum Offer {
    /// The subagent takes something.
    Send,
    /// It has to be looked for first.
    Check,
    SendAgain,
    /// Hermes is asked now.
    Wait,
    /// The subagent is over, and the words are still here.
    Keep,
    Nothing,
}

impl Follow {
    /// The subagent that is shown.
    fn shown(&self) -> Option<&Subagent> {
        self.subagents.get(self.open.as_ref()?)
    }

    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub(super) fn is_open_for(&self, id: &str) -> bool {
        self.open.as_deref() == Some(id)
    }

    /// Whether the running time of one is shown.
    pub(super) fn is_timed(&self) -> bool {
        self.shown().is_some_and(Subagent::is_running)
    }

    pub(super) fn can_open(&self, job: &Job) -> bool {
        // Hermes that lacks the list lacks this too. A new subagent isn't in the list that was read last.
        (job.is_listed || self.has_list) && !self.is_too_old
    }

    /// Whether a correction is on its way.
    pub(super) fn is_sending(&self) -> bool {
        self.subagents.values().any(|it| it.stage == Stage::Sending)
    }

    pub(super) fn has_words(&self, cx: &App) -> bool {
        self.subagents.values().any(|it| !it.words(cx).is_empty())
    }

    /// All that wasn't taken, for when the chat is left.
    pub(super) fn take(&mut self, cx: &App) -> Vec<Correction> {
        let subagents = std::mem::take(self).subagents.into_values();
        let corrections = subagents.map(|it| Correction {
            words: it.words(cx),
            is_unsure: it.stage.is_unsure(),
            job: it.job,
        });
        corrections.filter(|it| !it.words.is_empty()).collect()
    }

    /// Follows an event. It returns the subagent that ended with it.
    fn hear(&mut self, event: &Event) -> Option<String> {
        let kind = event.kind.strip_prefix("subagent.")?;
        let id = string(&event.payload, "subagent_id");
        let subagent = self.subagents.get_mut(id)?;
        self.has_news |= self.open.as_deref() == Some(id);
        match kind {
            // The same subagent can be sent off again.
            "start" | "spawn_requested" => subagent.revive(),
            "complete" => {
                subagent.end = Some(End::of(&event.payload));
                return Some(id.to_owned());
            }
            _ => {}
        }
        None
    }
}

impl End {
    /// Reads how a subagent ended from its event.
    fn of(payload: &Value) -> Self {
        match string(payload, "status") {
            "completed" => Self::Done,
            "interrupted" => Self::Stopped,
            "failed" | "error" => Self::Failed(string(payload, "summary").trim().to_owned()),
            "timeout" => Self::Failed("It took too long.".into()),
            _ => Self::Over,
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::Over => "Ended",
            Self::Done => "Done",
            Self::Stopped => "Stopped",
            Self::Failed(_) => "Failed",
        }
    }
}

impl Subagent {
    fn is_running(&self) -> bool {
        self.end.is_none() && self.job.started_at.is_some()
    }

    fn words(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_owned()
    }

    fn revive(&mut self) {
        self.end = None;
        self.is_final = false;
        if self.stage == Stage::Missed {
            self.stage = Stage::Writing;
        }
    }

    fn name(&self) -> SharedString {
        if self.job.text.is_empty() { "Subagent".into() } else { self.job.text.clone().into() }
    }
}

/// What can be done with what is in the box.
fn offer(stage: &Stage, has_words: bool, is_running: bool, is_over: bool) -> Offer {
    match stage {
        Stage::Sending | Stage::Unsure(Unsure::Looking) => Offer::Wait,
        Stage::Unsure(Unsure::New | Unsure::Failed) if has_words => Offer::Check,
        _ if is_over && has_words => Offer::Keep,
        Stage::Unsure(_) if is_running && has_words => Offer::SendAgain,
        _ if is_running => Offer::Send,
        // It hasn't started, but what was written before stays in view.
        _ if has_words => Offer::Wait,
        _ => Offer::Nothing,
    }
}

/// Says what became of the correction, and whether that is a problem.
fn note(stage: &Stage, has_words: bool, is_over: bool) -> Option<(String, bool)> {
    let (text, is_problem) = match stage {
        Stage::Sending => ("Sending", false),
        Stage::Taken(Read::NotYet) if is_over => ("Hermes took this, but the subagent has ended:", false),
        Stage::Taken(Read::NotYet) => {
            ("Hermes took this. The subagent reads it after its current step:", false)
        }
        Stage::Taken(Read::Yes) => ("The subagent has read this:", false),
        Stage::Unsure(Unsure::New) => {
            ("It isn't sure whether this arrived. Check that before you send it again.", true)
        }
        Stage::Unsure(Unsure::Looking) => ("Looking whether the subagent has this", false),
        Stage::Unsure(Unsure::Failed) => {
            ("Hermes didn't say whether the subagent has this. It may, so check again.", true)
        }
        Stage::Missed => ("Too late. The subagent ended before it read this.", true),
        _ if is_over && has_words => ("Too late. The subagent has ended, and didn't get this.", true),
        Stage::Unsure(Unsure::NotFound) => (
            "The subagent hasn't read this yet, but may still get it. If you send it again, it can get it twice.",
            true,
        ),
        Stage::Refused(Some(why)) => return Some((format!("The subagent didn't get this. {why}"), true)),
        Stage::Refused(None) => ("The subagent didn't take this. It may be about to end.", true),
        Stage::Writing => return None,
    };
    Some((text.to_owned(), is_problem))
}

/// What stands above the words for subagents that aren't shown. It never says that they weren't sent if they may have been.
fn unsent_title(is_unsure: bool) -> &'static str {
    match is_unsure {
        true => "A subagent may not have what you wrote:",
        false => "A subagent didn't get what you wrote:",
    }
}

/// How many times a subagent has read these words from the user, by its messages. Hermes can join several corrections.
fn times_read(answer: &Value, words: &str) -> usize {
    let corrections = list(&answer["rows"]).filter(|row| string(row, "display_kind") == "steer");
    corrections.map(|row| string(row, "text").matches(words).count()).sum()
}

impl ChatView {
    /// Shows what a subagent does in the place of the messages. A second time brings those back.
    pub(super) fn toggle_subagent(&mut self, job: &Job, window: &mut Window, cx: &mut Context<Self>) {
        if self.follow.is_open_for(&job.id) {
            return self.close_subagent(cx);
        }
        self.close_subagent(cx);
        if Searched::finder(self).is_some() {
            // It searches the messages, which are covered now.
            self.close_finder(window, cx);
        }
        self.add_subagent(job, window, cx);
        self.follow.open = Some(job.id.clone());
        if self.sizes.tile.is_some_and(|tile| tile < LOW.to_pixels(window.rem_size())) {
            self.background.fold();
        }
        self.tick(cx);
        self.watch_subagent(cx);
        cx.notify();
    }

    /// The messages come back. What the user wrote stays.
    pub(super) fn close_subagent(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.follow.open.take() else { return };
        self.follow.reading = None;
        let is_needed = |it: &Subagent| !it.words(cx).is_empty() || it.stage.is_open();
        if !self.follow.subagents.get(&id).is_some_and(is_needed) {
            self.follow.subagents.remove(&id);
        }
        cx.notify();
    }

    fn add_subagent(&mut self, job: &Job, window: &mut Window, cx: &mut Context<Self>) {
        if self.follow.subagents.contains_key(&job.id) {
            return;
        }
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, MOST_ROWS).submit_on_enter(true));
        let id = job.id.clone();
        cx.subscribe_in(&input, window, move |this, _, event, _, cx| match event {
            InputEvent::PressEnter { secondary, shift } if *secondary || !shift => {
                this.correct_subagent(&id, cx);
            }
            InputEvent::Change => {
                if let Some(subagent) = this.follow.subagents.get_mut(&id)
                    && !matches!(subagent.stage, Stage::Sending | Stage::Unsure(Unsure::Looking))
                {
                    // Other words are another correction.
                    subagent.stage = Stage::Writing;
                }
                cx.notify();
            }
            _ => {}
        })
        .detach();
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let chat = cx.weak_entity();
        let steps = cx.new(|cx| Steps::new(job.id.clone(), scroller.clone(), chat, cx));
        let subagent = Subagent {
            job: job.clone(),
            end: None,
            log: Log::default(),
            is_read: false,
            is_final: false,
            error: None,
            expanded: HashSet::new(),
            scroller,
            steps,
            drawn_at: Some(Instant::now()),
            input,
            window: window.window_handle(),
            stage: Stage::Writing,
            taken: Vec::new(),
        };
        self.follow.subagents.insert(job.id.clone(), subagent);
    }

    /// Takes back what wasn't taken when the chat was left.
    pub(super) fn restore_corrections(
        &mut self,
        corrections: Vec<Correction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for Correction { job, words, is_unsure } in corrections {
            self.add_subagent(&job, window, cx);
            let Some(subagent) = self.follow.subagents.get_mut(&job.id) else { continue };
            if is_unsure {
                subagent.stage = Stage::Unsure(Unsure::New);
            }
            subagent.input.update(cx, |input, cx| input.set_value(words, window, cx));
        }
    }

    /// Follows an event of the chat, after the list of what runs did.
    pub(super) fn follow_subagent(&mut self, event: &Event, cx: &mut Context<Self>) {
        if self.follow.subagents.is_empty() {
            return;
        }
        let ended = self.follow.hear(event);
        self.update_subagents(false, cx);
        if let Some(id) = ended {
            self.subagent_ended(&id, cx);
        }
    }

    /// Takes over what is known of the subagents. Those that Hermes doesn't list any more are over, if it was just asked.
    pub(super) fn update_subagents(&mut self, is_listed: bool, cx: &mut Context<Self>) {
        self.follow.has_list |= is_listed;
        let mut ended = Vec::new();
        for (id, subagent) in &mut self.follow.subagents {
            if let Some(job) = self.background.work.job(id) {
                subagent.job = job.clone();
                if subagent.end.is_some() {
                    subagent.revive();
                }
            } else if is_listed && subagent.end.is_none() {
                subagent.end = Some(End::Over);
                ended.push(id.clone());
            }
        }
        for id in ended {
            self.subagent_ended(&id, cx);
        }
    }

    fn subagent_ended(&mut self, id: &str, cx: &mut Context<Self>) {
        let words = self.follow.subagents.get(id).and_then(|it| match it.stage {
            Stage::Taken(Read::NotYet) => it.taken.last().cloned(),
            // It can have read this since the last look.
            Stage::Unsure(Unsure::NotFound) => Some(it.words(cx)).filter(|words| !words.is_empty()),
            _ => None,
        });
        if let Some(words) = words {
            self.look_for_correction(id, words, false, cx);
        }
        cx.notify();
    }

    /// The subagent whose steps are asked for: the one in view, as long as something can come.
    fn watched(&self) -> Option<&Subagent> {
        let subagent = self.follow.shown()?;
        let is_seen = subagent.drawn_at.is_some_and(|at| at.elapsed() < UNSEEN);
        let has_more = subagent.job.started_at.is_some() && !subagent.is_final;
        (self.is_live() && !self.follow.is_too_old && is_seen && has_more).then_some(subagent)
    }

    /// Reads the steps as long as they are in view.
    fn watch_subagent(&mut self, cx: &mut Context<Self>) {
        if self.follow.reading.is_some() || self.watched().is_none() {
            return;
        }
        self.follow.reading = Some(cx.spawn(async move |this, cx| {
            let mut waited = LONGEST;
            loop {
                let asked = this.update(cx, |this, _| {
                    let Some((id, is_over)) = this.watched().map(|it| (it.job.id.clone(), it.end.is_some()))
                    else {
                        // It goes on when the steps are drawn again.
                        this.follow.reading = None;
                        return None;
                    };
                    let has_news = std::mem::take(&mut this.follow.has_news);
                    if !has_news && !is_over && waited < LONGEST {
                        return Some(None);
                    }
                    let gateway = this.gateway.clone()?;
                    Some(Some((gateway, this.params(json!({"subagent_id": id})), id, is_over)))
                });
                let Ok(Some(ask)) = asked else { return };
                waited += 1;
                if let Some((gateway, params, id, was_over)) = ask {
                    waited = 1;
                    let answer = gateway.call("subagent.tail", params).await;
                    let is_kept = this.update(cx, |this, cx| {
                        // The connection is another one, or gone, and then this says nothing.
                        if this.gateway.as_ref().is_some_and(|it| *it == gateway) {
                            this.take_steps(&id, answer, was_over, cx);
                        }
                    });
                    if is_kept.is_err() {
                        return;
                    }
                }
                cx.background_executor().timer(PAUSE).await;
            }
        }));
    }

    fn take_steps(
        &mut self,
        id: &str,
        answer: anyhow::Result<Value>,
        was_over: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(subagent) = self.follow.subagents.get_mut(id) else { return };
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                let is_too_old = gateway::is_unknown(&error);
                self.follow.is_too_old |= is_too_old;
                subagent.error = Some(match is_too_old {
                    true => TOO_OLD.into(),
                    false => format!("Can't read what the subagent does. {error}").into(),
                });
                return cx.notify();
            }
        };
        let is_first = !std::mem::replace(&mut subagent.is_read, true);
        let had_error = subagent.error.take().is_some();
        subagent.is_final = was_over;
        let mut change = Change::Nothing;
        let before = subagent.log.steps().len();
        // Hermes has no log before the first step, and none any more soon after the end.
        if answer["available"] == true {
            change = subagent.log.read(string(&answer, "text"), answer["truncated"] == true);
        }
        let count = subagent.log.steps().len();
        match change {
            Change::Nothing => {}
            Change::From(first) => {
                _ = subagent.scroller.update(cx, |it, cx| it.splice(first..before, count - first, cx))
            }
            Change::All => {
                subagent.expanded.clear();
                subagent.scroller.update(cx, |it, cx| it.reset(count, cx));
            }
        }
        if is_first || had_error || change != Change::Nothing {
            subagent.steps.update(cx, |_, cx| cx.notify());
            cx.notify();
        }
    }

    /// Hands what the user wrote to the subagent. If that may have happened already, this looks first whether it did.
    fn correct_subagent(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(subagent) = self.follow.subagents.get(id).filter(|_| self.is_live()) else { return };
        let words = subagent.words(cx);
        match offer(&subagent.stage, !words.is_empty(), subagent.is_running(), subagent.end.is_some()) {
            Offer::Check => self.look_for_correction(id, words, false, cx),
            // The subagent can have read it since the last look.
            Offer::SendAgain => self.look_for_correction(id, words, true, cx),
            Offer::Send if !words.is_empty() => self.send_correction(id, words, cx),
            _ => {}
        }
    }

    fn send_correction(&mut self, id: &str, words: String, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone().filter(|_| self.is_live()) else { return };
        let params = self.params(json!({"subagent_id": id, "text": words}));
        let Some(subagent) = self.follow.subagents.get_mut(id) else { return };
        subagent.stage = Stage::Sending;
        cx.notify();
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            let answer = gateway.call("subagent.steer", params).await;
            this.update(cx, |this, cx| {
                let stage = after_sending(&answer);
                let is_taken = matches!(stage, Stage::Taken(_));
                this.set_stage(&id, stage, words, cx);
                if !is_taken {
                    // It may be over, which the list says.
                    this.read_work(cx);
                } else if this.follow.subagents.get(&id).is_some_and(|it| it.end.is_some()) {
                    this.subagent_ended(&id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Looks among the messages of the subagent whether it has read these words. If it hasn't, they are sent once more
    /// with `is_again`.
    fn look_for_correction(&mut self, id: &str, words: String, is_again: bool, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        let params = self.params(json!({"subagent_id": id, "order": "latest", "limit": LOOKED_AT}));
        let Some(subagent) = self.follow.subagents.get_mut(id) else { return };
        if matches!(subagent.stage, Stage::Unsure(_)) {
            subagent.stage = Stage::Unsure(Unsure::Looking);
        }
        cx.notify();
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            let answer = gateway.call("session.transcript", params).await;
            this.update(cx, |this, cx| {
                let Some(subagent) = this.follow.subagents.get_mut(&id) else { return };
                // The same words can have been taken before.
                let known = subagent.taken.iter().filter(|it| **it == words).count();
                let count =
                    answer.ok().filter(|it| it["available"] != false).map(|it| times_read(&it, &words));
                let is_over = subagent.end.is_some();
                match after_looking(&subagent.stage, count, known, is_over) {
                    Some(Stage::Unsure(Unsure::NotFound)) if is_again && subagent.is_running() => {
                        // If the connection is gone, this is still true.
                        subagent.stage = Stage::Unsure(Unsure::NotFound);
                        this.send_correction(&id, words, cx);
                        cx.notify();
                    }
                    Some(stage) => this.set_stage(&id, stage, words, cx),
                    None => {}
                }
            })
            .ok();
        })
        .detach();
    }

    /// Puts words that the subagent has read out of the box, and those that it won't read any more back into it.
    fn set_stage(&mut self, id: &str, stage: Stage, words: String, cx: &mut Context<Self>) {
        let Some(subagent) = self.follow.subagents.get_mut(id) else { return };
        let was_taken = matches!(subagent.stage, Stage::Taken(_));
        subagent.stage = stage.clone();
        let text = match stage {
            Stage::Taken(_) if !was_taken => {
                subagent.taken.push(words);
                String::new()
            }
            Stage::Missed if was_taken => {
                subagent.taken.pop();
                words
            }
            _ => return cx.notify(),
        };
        let (input, window) = (subagent.input.clone(), subagent.window);
        cx.notify();
        cx.defer(move |cx| {
            window.update(cx, |_, window, cx| input.update(cx, |it, cx| it.set_value(text, window, cx))).ok();
        });
    }

    /// The box with what the subagent does, if one is open.
    pub(super) fn followed(&mut self, theme: Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = self.follow.open.clone()?;
        let subagent = self.follow.subagents.get_mut(&id)?;
        subagent.drawn_at = Some(Instant::now());
        self.watch_subagent(cx);
        if self.sizes.is_flat {
            // Only its border would be left, which looks like a mistake.
            return Some(div().flex_1().min_h_0().into_any_element());
        }
        let subagent = self.follow.subagents.get(&id)?;
        let center = |child: AnyElement| {
            let center = div().flex_1().min_h_0().flex().items_center().justify_center().px_3();
            center.text_center().text_color(theme.muted).child(child).into_any_element()
        };
        let error = subagent.error.clone().map(|error| div().text_color(theme.error).child(error));
        let is_over = subagent.end.is_some();
        let (steps, error) = match error {
            _ if !subagent.log.steps().is_empty() => {
                let (steps, place) = (subagent.steps.clone(), div().flex_1().min_h_0());
                // What runs looks different without a connection, and nothing tells the cached view.
                let place = match self.is_live() {
                    true => place.child(steps.cached(StyleRefinement::default().size_full())),
                    false => place.child(steps),
                };
                (place.into_any_element(), error)
            }
            _ if subagent.job.started_at.is_none() && !is_over => {
                (center("It waits for its turn, and hasn't started yet.".into_any_element()), None)
            }
            Some(error) => (center(error.into_any_element()), None),
            None if is_over && (subagent.is_final || subagent.is_read) => (
                center("Hermes doesn't show the steps of a subagent that has ended.".into_any_element()),
                None,
            ),
            None if subagent.is_read => {
                (center("Hermes doesn't have any steps of it yet.".into_any_element()), None)
            }
            None if self.is_live() => (center(loader(16., theme.muted).into_any_element()), None),
            None => (center("Not connected".into_any_element()), None),
        };
        let reason = match &subagent.end {
            Some(End::Failed(reason)) if !reason.is_empty() => Some(reason.clone()),
            _ => None,
        };
        let reason = reason.map(|reason| {
            let text = div().max_h(rems(5.)).overflow_hidden().text_color(theme.error);
            text.flex_none().px_2().child(selectable("subagent-reason", reason))
        });
        let content = div()
            .id("subagent")
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            // Only if there isn't even enough space for the box, since the steps give way before.
            .overflow_y_scroll()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(self.subagent_title(subagent, theme, cx))
            .child(steps)
            .children(reason)
            .children(error.map(|error| error.flex_none().px_2().text_xs()))
            .children(self.correction_box(&id, subagent, theme, cx));
        let place = div().flex_1().min_h_0().px_5().pt_3().pb_2();
        Some(place.child(column().h_full().child(content)).into_any_element())
    }

    fn subagent_title(&self, subagent: &Subagent, theme: Theme, cx: &mut Context<Self>) -> Div {
        let Subagent { job, end, .. } = subagent;
        let name = subagent.name();
        let state = match end {
            Some(end) => end.name().to_owned(),
            // Nobody knows what it does meanwhile.
            None if !self.is_live() => "Not connected".into(),
            // As in the list of what runs, so that it fits into a narrow tile.
            None => match job.started_at {
                _ if job.is_stopping => "Stopping".into(),
                Some(start) => elapsed(now() - start),
                None => "Waiting".into(),
            },
        };
        let icon = match end {
            None if job.started_at.is_some() && self.is_live() => {
                loader(12., theme.accent).into_any_element()
            }
            _ => subagent_icon().xsmall().text_color(theme.muted).into_any_element(),
        };
        // A subagent of a subagent is in the same list, so it says whose it is.
        let parent = job.parent.as_ref().map(|id| {
            let job = self.background.work.job(id).or(self.follow.subagents.get(id).map(|it| &it.job));
            match job.filter(|job| !job.text.is_empty()) {
                Some(job) => format!("Started by the subagent “{}”", job.text),
                None => "Started by another subagent".into(),
            }
        });
        let parent = parent.map(|parent| {
            let line = div().id("subagent-parent").min_w_0().truncate().child(parent.clone());
            div().flex().px_2().child(line.tooltip(title_tooltip(parent.into())))
        });
        let back = Button::new("close-subagent").ghost().xsmall().icon(IconName::ArrowLeft);
        let back = back.tooltip("Back to the chat");
        let title =
            div().id("subagent-title").flex_1().min_w(rems(4.)).truncate().text_sm().text_color(theme.text);
        let title = title.font_weight(FontWeight::SEMIBOLD).tooltip(title_tooltip(name.clone())).child(name);
        let row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(back.on_click(cx.listener(|this, _, _, cx| this.close_subagent(cx))))
            .child(icon_slot().child(icon))
            .child(title)
            .child(div().min_w_0().truncate().pr_1().child(state));
        let title = div().flex_none().flex().flex_col().gap_1().text_xs().text_color(theme.muted);
        title.child(row).children(parent)
    }

    /// The box for a correction. Once the subagent is over, it only has the words that it didn't get.
    fn correction_box(
        &self,
        id: &str,
        subagent: &Subagent,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (stage, words) = (&subagent.stage, subagent.words(cx));
        let (has_words, is_over) = (!words.is_empty(), subagent.end.is_some());
        let offer = offer(stage, has_words, subagent.is_running(), is_over);
        let note = note(stage, has_words, is_over);
        if (offer == Offer::Nothing && note.is_none()) || (self.follow.is_too_old && !has_words) {
            return None;
        }
        let note = note.map(|(text, is_problem)| {
            let color = if is_problem { theme.warning } else { theme.muted };
            let taken = subagent.taken.last().filter(|_| matches!(stage, Stage::Taken(_))).map(|words| {
                let line = div().id("taken").min_w_0().truncate().text_color(theme.text);
                line.tooltip(title_tooltip(words.clone().into())).child(format!("“{}”", one_line(words)))
            });
            div().px_1().flex().flex_col().text_color(color).child(text).children(taken)
        });
        let click = {
            let id = id.to_owned();
            cx.listener(move |this, _, _, cx| this.correct_subagent(&id, cx))
        };
        let can_send = self.is_live() && has_words;
        let send = matches!(offer, Offer::Send | Offer::Wait).then(|| {
            Button::new("correct")
                .outline()
                .small()
                .flex_none()
                .icon(IconName::ArrowUp)
                .tooltip("Send to the subagent (Enter)")
                .disabled(!can_send || offer == Offer::Wait)
        });
        let again = match offer {
            Offer::Check => Some("Check"),
            Offer::SendAgain => Some("Send again"),
            _ => None,
        };
        let again = again.map(|label| card_button("correct-again", label).outline().disabled(!can_send));
        let (send, again) = match send {
            Some(send) => (Some(send.on_click(click)), None),
            None => (None, again.map(|again| again.on_click(click))),
        };
        let keep = (offer == Offer::Keep).then(|| {
            let (used, dismissed) = (id.to_owned(), id.to_owned());
            let use_it = card_button("use-correction", "Use as message").outline();
            let use_it = use_it.tooltip("Put it into the message box");
            let dismiss = card_button("dismiss-correction", "Dismiss").ghost();
            [
                use_it.on_click(
                    cx.listener(move |this, _, window, cx| this.drop_correction(&used, true, window, cx)),
                ),
                dismiss.on_click(cx.listener(move |this, _, window, cx| {
                    this.drop_correction(&dismissed, false, window, cx)
                })),
            ]
        });
        let buttons = again.into_iter().chain(keep.into_iter().flatten()).collect::<Vec<_>>();
        let buttons = (!buttons.is_empty()).then(|| card_buttons().px_1().children(buttons));
        let placeholders = ("Correct this subagent".into(), "Correct it".into());
        let is_readonly = matches!(offer, Offer::Wait | Offer::Keep | Offer::Nothing);
        let has_box = offer != Offer::Nothing;
        let text = has_box.then(|| {
            let text = message_box(&subagent.input, placeholders, |_, _, _| false, is_readonly, theme);
            let text = text.flex_1().min_w_0().overflow_hidden().text_sm().text_color(theme.text);
            div()
                .flex()
                .items_end()
                .gap_1()
                .pl_1()
                .child(text)
                .children(send.map(|send| div().flex_none().pb_1().child(send)))
        });
        // It is right above the message box, so it says for whom it is.
        let title = has_box.then(|| {
            let line = div().flex().items_center().gap_2().px_1();
            let line = line.child(icon_slot().child(subagent_icon().xsmall().text_color(theme.accent)));
            line.child(div().flex_1().min_w_0().child("Only for this subagent, not for the chat"))
        });
        let place = div().flex_none().flex().flex_col().gap_1().p_2().rounded_md().border_1();
        let color = if has_box && !is_over { theme.accent.opacity(0.5) } else { theme.border };
        let place = place.border_color(color).bg(theme.panel).text_xs().text_color(theme.muted);
        Some(place.children(title.filter(|_| !is_over)).children(text).children(note).children(buttons))
    }

    /// Puts the words that a subagent didn't get into the message box, or forgets them.
    fn drop_correction(&mut self, id: &str, is_used: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(subagent) = self.follow.subagents.get_mut(id) else { return };
        let words = subagent.words(cx);
        subagent.stage = Stage::Writing;
        subagent.input.update(cx, |input, cx| input.set_value("", window, cx));
        if is_used {
            self.take_words(&words, window, cx);
        }
        cx.notify();
    }

    /// Says that there are words for a subagent that isn't shown, or they would seem to be lost.
    pub(super) fn corrections_line(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let mut waiting = self.follow.subagents.iter().collect::<Vec<_>>();
        waiting.retain(|(id, it)| !self.follow.is_open_for(id) && !it.words(cx).is_empty());
        waiting.sort_by_key(|(id, _)| *id);
        if waiting.is_empty() {
            return None;
        }
        let title = unsent_title(waiting.iter().any(|(_, it)| it.stage.is_unsure()));
        let rows = waiting.into_iter().map(|(id, subagent)| {
            let job = subagent.job.clone();
            let open = Button::new(SharedString::from(format!("open-correction-{id}"))).outline().xsmall();
            let open = open
                .label("Open")
                .on_click(cx.listener(move |this, _, window, cx| this.toggle_subagent(&job, window, cx)));
            let words = one_line(&subagent.words(cx));
            let line = div().id(SharedString::from(format!("correction-{id}"))).flex_1().min_w_0().truncate();
            let line = line
                .text_color(theme.text)
                .tooltip(title_tooltip(format!("For “{}”", subagent.name()).into()));
            div().flex().items_center().gap_2().child(line.child(words)).child(open)
        });
        let rows = rows.collect::<Vec<_>>();
        let lines = div().px_2().flex().flex_col().gap_1().text_xs().text_color(theme.muted);
        Some(lines.child(title).children(rows))
    }

    /// Draws a step of a subagent.
    fn step(&self, id: &str, index: usize, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(subagent) = self.follow.subagents.get(id) else { return div().into_any_element() };
        let Some(step) = subagent.log.steps().get(index) else { return div().into_any_element() };
        let is_open = subagent.expanded.contains(&index);
        let icon = |name, color: Hsla| Icon::new(name).xsmall().text_color(color).into_any_element();
        let line = |icon, name: &str, summary: &str| {
            let id = id.to_owned();
            let click = cx.listener(move |this, _, _, cx| this.toggle_step(&id, index, cx));
            let name = SharedString::from(name.to_owned());
            step_line(("step", index), icon, name, summary.to_owned().into(), is_open, theme).on_click(click)
        };
        let more = |text: String, cx: &App| {
            is_open.then(|| code(("step-detail", index), text, theme, cx).ml(rems(0.9375)).mt_1().mb_2())
        };
        let row = match step {
            Step::Task(text) => {
                let line = line(icon(IconName::ArrowRight, theme.muted), "Task", text);
                div().child(line).children(more(text.clone(), cx))
            }
            Step::Thought(text) => {
                let line = line(icon(IconName::Asterisk, theme.muted), "Thought", text);
                div().child(line).children(more(text.clone(), cx))
            }
            Step::Tool { name, input, result } => {
                let icon = match result {
                    None if subagent.is_running() && self.is_live() => {
                        loader(12., theme.accent).into_any_element()
                    }
                    None => icon(IconName::Minus, theme.muted),
                    Some(Outcome { has_failed: true, .. }) => icon(IconName::CircleX, theme.error),
                    Some(_) => icon(IconName::Check, theme.success),
                };
                let result = result.as_ref().map(|it| it.text.as_str()).unwrap_or_default();
                let detail = [input.as_str(), result].into_iter().filter(|it| !it.is_empty());
                let detail = detail.collect::<Vec<_>>().join("\n\n");
                let detail = if detail.is_empty() { "No details".into() } else { detail };
                div()
                    .child(line(icon, name, if input.is_empty() { result } else { input }))
                    .children(more(detail, cx))
            }
            Step::Text(text) => div().px_2().py_2().child(selectable(("step-text", index), text.clone())),
            Step::Error(text) => {
                let text = selectable(("step-text", index), text.clone());
                div().px_2().py_2().text_color(theme.error).child(text)
            }
        };
        let earlier = (index == 0 && subagent.log.starts_late).then(|| {
            let line = div().px_2().pb_2().text_xs().text_color(theme.muted);
            line.child("Hermes only shows the newest steps.")
        });
        div().children(earlier).child(row).into_any_element()
    }

    fn toggle_step(&mut self, id: &str, index: usize, cx: &mut Context<Self>) {
        let Some(subagent) = self.follow.subagents.get_mut(id) else { return };
        if !subagent.expanded.remove(&index) {
            subagent.expanded.insert(index);
        }
        subagent.scroller.update(cx, |it, cx| it.remeasure_items(index..index + 1, cx));
        subagent.steps.update(cx, |_, cx| cx.notify());
    }
}

/// What the answer to a correction says about it.
fn after_sending(answer: &anyhow::Result<Value>) -> Stage {
    match answer {
        Ok(answer) if answer["status"] == "queued" => Stage::Taken(Read::NotYet),
        Ok(_) => Stage::Refused(None),
        Err(error) if gateway::is_unknown(error) => Stage::Refused(Some(TOO_OLD.into())),
        Err(error) => match error.downcast_ref::<Refusal>() {
            Some(refusal) if refusal.is_sure() => Stage::Refused(Some(refusal.to_string())),
            _ => Stage::Unsure(Unsure::New),
        },
    }
}

/// What the messages of the subagent say about a correction. It has read these words `count` times, if that is known, and
/// was sent them `known` times for sure.
fn after_looking(stage: &Stage, count: Option<usize>, known: usize, is_over: bool) -> Option<Stage> {
    match (stage, count) {
        (Stage::Taken(Read::NotYet), Some(count)) if count >= known => Some(Stage::Taken(Read::Yes)),
        (Stage::Taken(Read::NotYet), Some(_)) if is_over => Some(Stage::Missed),
        (Stage::Unsure(Unsure::Looking), None) => Some(Stage::Unsure(Unsure::Failed)),
        (Stage::Unsure(Unsure::Looking), Some(count)) if count > known => Some(Stage::Taken(Read::Yes)),
        (Stage::Unsure(Unsure::Looking), Some(_)) if is_over => Some(Stage::Missed),
        (Stage::Unsure(Unsure::Looking), Some(_)) => Some(Stage::Unsure(Unsure::NotFound)),
        _ => None,
    }
}

/// The steps of a subagent. They are a cached view of their own, as the messages are.
struct Steps {
    id: String,
    chat: WeakEntity<ChatView>,
    scroller: Entity<MessageScrollerState>,
}

impl Steps {
    fn new(
        id: String,
        scroller: Entity<MessageScrollerState>,
        chat: WeakEntity<ChatView>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&scroller, |_, _, cx| cx.notify()).detach();
        cx.observe_global::<Preferences>(|this, cx| {
            this.scroller.update(cx, |scroller, cx| scroller.remeasure(cx));
        })
        .detach();
        Self { id, chat, scroller }
    }
}

impl Render for Steps {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        let Some(chat) = self.chat.upgrade() else { return div() };
        let id = self.id.clone();
        let scroller = MessageScroller::new("steps", self.scroller.clone(), move |index, _, cx| {
            chat.update(cx, |chat, cx| chat.step(&id, index, theme, cx))
        })
        .with_row_style(StyleRefinement::default().pb_0().px_0())
        .with_bottom_fade(theme.background);
        div().size_full().child(scroller)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_says_what_became_of_a_correction() {
        let refusal =
            |code, message: &str| Err(Refusal { code, message: message.into(), data: Value::Null }.into());
        assert_eq!(after_sending(&Ok(json!({"status": "queued"}))), Stage::Taken(Read::NotYet));
        assert_eq!(after_sending(&Ok(json!({"status": "rejected"}))), Stage::Refused(None));
        assert_eq!(after_sending(&refusal(4001, "not_found")), Stage::Refused(Some("not_found".into())));
        assert_eq!(after_sending(&refusal(-32601, "Method not found")), Stage::Refused(Some(TOO_OLD.into())));
        // It may have arrived after all.
        assert_eq!(after_sending(&refusal(5001, "storage_unavailable")), Stage::Unsure(Unsure::New));
        assert_eq!(
            after_sending(&Err(anyhow::anyhow!("Hermes doesn't answer."))),
            Stage::Unsure(Unsure::New)
        );
    }

    #[test]
    fn nothing_unclear_is_sent_again_before_the_app_has_looked() {
        for stage in [Unsure::New, Unsure::Failed].map(Stage::Unsure) {
            assert!(offer(&stage, true, true, false) == Offer::Check);
            assert!(offer(&stage, true, false, true) == Offer::Check, "also after the end");
        }
        assert!(offer(&Stage::Unsure(Unsure::NotFound), true, true, false) == Offer::SendAgain);
        for stage in [Stage::Sending, Stage::Unsure(Unsure::Looking)] {
            assert!(offer(&stage, true, true, false) == Offer::Wait);
        }
    }

    #[test]
    fn a_correction_is_followed_until_it_is_clear_what_became_of_it() {
        let unsure = [Unsure::New, Unsure::Looking, Unsure::NotFound, Unsure::Failed].map(Stage::Unsure);
        for stage in unsure.into_iter().chain([Stage::Sending]) {
            assert!(stage.is_open() && stage.is_unsure());
        }
        // The subagent can end before it reads this, also while it isn't shown.
        let taken = Stage::Taken(Read::NotYet);
        assert!(taken.is_open() && !taken.is_unsure());
        for stage in [Stage::Writing, Stage::Taken(Read::Yes), Stage::Refused(None), Stage::Missed] {
            assert!(!stage.is_open() && !stage.is_unsure());
        }
    }

    #[test]
    fn a_subagent_that_does_not_run_takes_nothing() {
        for stage in [Stage::Writing, Stage::Refused(None), Stage::Missed, Stage::Unsure(Unsure::NotFound)] {
            assert!(offer(&stage, true, false, true) == Offer::Keep);
            assert!(offer(&stage, false, false, true) == Offer::Nothing);
            assert!(offer(&stage, false, false, false) == Offer::Nothing, "it waits for its turn");
        }
        assert!(offer(&Stage::Writing, false, true, false) == Offer::Send);
    }

    #[test]
    fn looks_for_a_correction_among_the_messages() {
        let answer = json!({"rows": [
            {"role": "user", "text": "Be brief"},
            {"role": "user", "text": "Be brief\nOnly this year", "display_kind": "steer"},
            {"role": "assistant", "text": "Be brief"},
        ]});
        assert_eq!((times_read(&answer, "Be brief"), times_read(&answer, "Last year")), (1, 0));
        assert_eq!(times_read(&Value::Null, "Be brief"), 0);
        let looking = Stage::Unsure(Unsure::Looking);
        assert_eq!(after_looking(&looking, Some(1), 0, false), Some(Stage::Taken(Read::Yes)));
        // It was taken before, and that is the one which is there.
        assert_eq!(after_looking(&looking, Some(1), 1, false), Some(Stage::Unsure(Unsure::NotFound)));
        assert_eq!(after_looking(&looking, Some(0), 0, true), Some(Stage::Missed));
        assert_eq!(after_looking(&looking, None, 0, true), Some(Stage::Unsure(Unsure::Failed)));
        let taken = Stage::Taken(Read::NotYet);
        assert_eq!(after_looking(&taken, Some(1), 1, true), Some(Stage::Taken(Read::Yes)));
        assert_eq!(after_looking(&taken, Some(0), 1, true), Some(Stage::Missed));
        assert_eq!(after_looking(&taken, None, 1, true), None, "nobody knows");
        assert_eq!(after_looking(&Stage::Writing, Some(1), 0, true), None, "the user wrote something else");
    }

    #[test]
    fn knows_how_a_subagent_ended() {
        let end = |status: &str| End::of(&json!({"status": status, "summary": " No model "}));
        assert_eq!((end("completed"), end("interrupted"), end("new")), (End::Done, End::Stopped, End::Over));
        assert_eq!(end("error"), End::Failed("No model".into()));
    }
}
