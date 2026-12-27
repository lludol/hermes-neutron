//! What Hermes goes on with by itself in a chat: a goal, which it works on turn after turn until a second model finds
//! that it is reached, and a loop, which does the same thing again and again. Both cost money without a click for each
//! turn, so this says how far they are, and why they ended.

use crate::transcript::Event;
use serde_json::Value;

/// Hermes tells all apps with this event when something about them changed.
pub const UPDATE: &str = "session.control.update";

/// How many letters of a reason are kept, which a model wrote.
const MAX_REASON: usize = 300;

/// In seconds.
pub const DAY: u64 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Goal,
    Loop,
    /// The older form of a loop, which has no end.
    Heartbeat,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Goal => "goal",
            Self::Loop => "loop",
            Self::Heartbeat => "heartbeat",
        }
    }

    /// The action of Hermes that ends it for good.
    pub fn ending(self) -> &'static str {
        if self == Self::Loop { "loop.stop" } else { self.action("clear") }
    }

    fn action(self, name: &'static str) -> &'static str {
        match (self, name) {
            (Self::Goal, "clear") => "goal.clear",
            (Self::Goal, "pause") => "goal.pause",
            (Self::Goal, _) => "goal.resume",
            (Self::Loop, "pause") => "loop.pause",
            (Self::Loop, _) => "loop.resume",
            (Self::Heartbeat, "clear") => "heartbeat.clear",
            (Self::Heartbeat, "pause") => "heartbeat.pause",
            (Self::Heartbeat, _) => "heartbeat.resume",
        }
    }
}

/// What the user can do with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Pause,
    Resume,
    /// It is gone after this, also once it is done.
    End,
}

impl Act {
    pub fn action(self, kind: Kind) -> &'static str {
        match self {
            Self::Pause => kind.action("pause"),
            Self::Resume => kind.action("resume"),
            Self::End => kind.ending(),
        }
    }
}

/// Why it is paused.
#[derive(Clone, Debug, PartialEq)]
pub enum Why {
    User,
    /// Somebody stopped a turn, or gave Hermes something else to do in it.
    Interrupted,
    /// All its turns or runs are used.
    Limit,
    /// Hermes needs something of the user, whose answer lets it go on.
    NeedsUser(String),
    Impossible(String),
    Other(String),
}

impl Why {
    /// These are the beginnings that Hermes writes, in `hermes_cli/goals/manager.py` and `hermes_cli/loops.py`.
    fn parse(reason: &str) -> Self {
        let after = |start: &str| reason.strip_prefix(start).map(short);
        if let Some(what) = after("waiting on you: ") {
            return Self::NeedsUser(what);
        }
        if let Some(why) = after("judged unachievable: ").or(after("stop condition judged unachievable: ")) {
            return Self::Impossible(why);
        }
        match reason {
            "" | "user-paused" => Self::User,
            _ if reason.starts_with("turn budget exhausted")
                || reason.starts_with("tick budget exhausted") =>
            {
                Self::Limit
            }
            _ if reason.starts_with("Interrupted by user") => Self::Interrupted,
            _ => Self::Other(short(reason)),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    On,
    /// It is on, but waits for something else, such as a command in the background.
    Waits(String),
    Paused(Why),
    /// It is over, with what Hermes says about it.
    Done(String),
    /// Somebody ended it. Only this app says so, until the user puts it away.
    Stopped,
}

/// A goal or a loop of a chat.
#[derive(Clone, Debug, PartialEq)]
pub struct Own {
    pub kind: Kind,
    /// What it is about, in the words of who began it.
    pub text: String,
    pub state: State,
    /// How many turns or runs it had. That of a loop is counted when it starts, and that of a goal when it ends.
    pub count: u64,
    /// How many it can have, if there is a limit.
    pub most: Option<u64>,
    /// The pause between two runs, in seconds, unless Hermes chooses it.
    pub every: Option<u64>,
    /// Hermes has begun a run, or that waits for the running turn.
    pub is_running: bool,
}

impl Own {
    fn goal(known: &Value) -> Option<Self> {
        let state = match text(known, "status") {
            "active" if known["wait_barrier"].is_object() => {
                State::Waits(short(text(&known["wait_barrier"], "reason")))
            }
            "active" => State::On,
            "paused" => State::Paused(Why::parse(text(known, "paused_reason"))),
            "done" => State::Done(short(text(known, "last_reason"))),
            _ => return None,
        };
        Some(Self {
            kind: Kind::Goal,
            text: text(known, "title").trim().to_owned(),
            state,
            count: known["turns_used"].as_u64().unwrap_or(0),
            most: number(known, "max_turns"),
            every: None,
            is_running: false,
        })
    }

    fn repeated(known: &Value) -> Option<Self> {
        let state = match text(known, "status") {
            "active" if known["deferred_by_goal"] == true => State::Waits("the goal comes first".into()),
            "active" => State::On,
            "paused" => State::Paused(Why::parse(text(known, "paused_reason"))),
            "done" => State::Done(match text(known, "last_stop_reason") {
                // The count says it.
                reason if reason.starts_with("completed the requested") => String::new(),
                reason => short(reason.strip_prefix("stop condition met: ").unwrap_or(reason)),
            }),
            _ => return None,
        };
        Some(Self {
            kind: Kind::Loop,
            text: text(known, "prompt").trim().to_owned(),
            count: known["ticks_fired"].as_u64().unwrap_or(0),
            most: number(known, "times").or(number(known, "max_ticks")),
            every: number(known, "interval_seconds").filter(|_| text(known, "mode") == "interval"),
            is_running: state == State::On && known["awaiting_response"] == true,
            state,
        })
    }

    fn heartbeat(known: &Value) -> Option<Self> {
        let state = match text(known, "status") {
            "active" => State::On,
            "paused" => State::Paused(Why::User),
            _ => return None,
        };
        Some(Self {
            kind: Kind::Heartbeat,
            text: text(known, "prompt").trim().to_owned(),
            state,
            count: known["fire_count"].as_u64().unwrap_or(0),
            most: None,
            every: number(known, "interval_seconds"),
            is_running: false,
        })
    }

    /// Whether it goes on by itself, now or once what it waits for is over.
    pub fn is_on(&self) -> bool {
        matches!(self.state, State::On | State::Waits(_))
    }

    /// Whether nothing comes after this any more.
    pub fn is_over(&self) -> bool {
        matches!(self.state, State::Done(_) | State::Stopped)
    }

    pub fn needs_user(&self) -> bool {
        matches!(self.state, State::Paused(Why::NeedsUser(_)))
    }

    /// How far it is, where `is_working` says that a turn runs.
    pub fn progress(&self, is_working: bool) -> String {
        let (one, all) = if self.kind == Kind::Goal { ("Turn", "turns") } else { ("Run", "runs") };
        let current = match self.kind {
            Kind::Goal => (is_working && self.state == State::On).then_some(self.count + 1),
            _ => (is_working && self.is_running).then_some(self.count),
        };
        let current = current.map(|current| current.min(self.most.unwrap_or(u64::MAX)).max(1));
        match (current, self.most) {
            (Some(current), Some(most)) => format!("{one} {current} of {most}"),
            (Some(current), None) => format!("{one} {current}"),
            (None, Some(most)) => format!("{} of {most} {all}", self.count.min(most)),
            (None, None) if self.count == 1 => format!("1 {}", one.to_lowercase()),
            (None, None) => format!("{} {all}", self.count),
        }
    }

    /// What it does, or why it doesn't go on. `is_working` says that a turn runs, and `is_stuck` that nothing does and
    /// nothing shows that something will. Hermes doesn't say how long it checks a goal, so it still can go on.
    pub fn words(&self, is_working: bool, is_stuck: bool) -> String {
        let because = |start: &str, why: &str| match why {
            "" => start.to_owned(),
            why => format!("{start}: {why}"),
        };
        match &self.state {
            State::On if self.kind == Kind::Goal && is_stuck => {
                "No turn runs now. It can go on by itself, or after your next message.".into()
            }
            State::On if self.kind == Kind::Goal => "Goes on by itself".into(),
            State::On => match (self.every.map(every), self.most) {
                (Some(every), Some(_)) => format!("Every {every}, by itself"),
                (Some(every), None) => format!("Every {every}, by itself and without a limit"),
                (None, Some(_)) => "Runs by itself again and again".into(),
                (None, None) => "Runs by itself again and again, without a limit".into(),
            },
            State::Waits(why) => because("Waits", why),
            State::Paused(Why::User | Why::Interrupted) if is_working => {
                "Paused. This turn is the last one.".into()
            }
            State::Paused(Why::User) => "Paused".into(),
            State::Paused(Why::Interrupted) => "Paused, since its turn was interrupted".into(),
            State::Paused(Why::Limit) => "Paused at its limit".into(),
            State::Paused(Why::NeedsUser(what)) => because("Needs your answer", what),
            State::Paused(Why::Impossible(why)) => because("Paused, since it can't be done", why),
            State::Paused(Why::Other(why)) => because("Paused", why),
            State::Done(why) => because("Done", why),
            State::Stopped => "Stopped".into(),
        }
    }

    /// How much more it can cost if the user lets it go on.
    pub fn what_resumes(&self) -> String {
        let is_goal = self.kind == Kind::Goal;
        let left = self.most.map(|most| match most.saturating_sub(self.count) {
            // Hermes counts from 0 again. A loop has one more run instead.
            0 if is_goal => most,
            0 => 1,
            left => left,
        });
        match (left, is_goal) {
            (Some(1), true) => "Goes on at once, for 1 more turn".into(),
            (Some(left), true) => format!("Goes on at once, for up to {left} more turns"),
            (None, true) => "Goes on at once".into(),
            (Some(1), false) => "The next run starts at once, and is the last one".into(),
            (Some(left), false) => format!("The next run starts at once, with up to {left} in all"),
            (None, false) => "The next run starts at once".into(),
        }
    }
}

/// All that goes on by itself in a chat.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Owns {
    all: Vec<Own>,
}

impl Owns {
    /// Reads what Hermes answers or tells, which has it as `control`.
    pub fn parse(answer: &Value) -> Option<Self> {
        let control = &answer["control"];
        control.is_object().then(|| {
            let known = [
                Own::goal(&control["goal"]),
                Own::repeated(&control["loop"]),
                Own::heartbeat(&control["heartbeat"]),
            ];
            Self { all: known.into_iter().flatten().collect() }
        })
    }

    pub fn of_event(event: &Event) -> Option<Self> {
        (event.kind == UPDATE).then(|| Self::parse(&event.payload)).flatten()
    }

    pub fn all(&self) -> &[Own] {
        &self.all
    }

    pub fn get(&self, kind: Kind) -> Option<&Own> {
        self.all.iter().find(|it| it.kind == kind)
    }

    /// Whether Hermes has something that isn't over, so that nothing else can start.
    pub fn open(&self) -> Option<&Own> {
        self.all.iter().find(|it| !it.is_over())
    }

    /// Whether Hermes would end this one, and nothing else, if it is asked to. For a loop that is over, it takes the
    /// order for the heartbeat instead: `_heartbeat_control` in `hermes_cli/loops.py`.
    pub fn can_end(&self, kind: Kind) -> bool {
        let is_done = matches!(self.get(kind).map(|it| &it.state), Some(State::Done(_)));
        !(kind == Kind::Loop && is_done && self.get(Kind::Heartbeat).is_some_and(|it| !it.is_over()))
    }

    /// Whether turns come one after the other.
    pub fn has_active_goal(&self) -> bool {
        self.get(Kind::Goal).is_some_and(|it| it.state == State::On)
    }

    /// Takes over what Hermes has now. What it has no more was ended by somebody, and says so until the user puts it
    /// away, unless it was over before.
    pub fn update(&mut self, new: Self) {
        let mut all = new.all;
        for old in std::mem::take(&mut self.all) {
            if all.iter().any(|it| it.kind == old.kind) || matches!(old.state, State::Done(_)) {
                continue;
            }
            all.push(Own { state: State::Stopped, is_running: false, ..old });
        }
        all.sort_by_key(|it| it.kind as usize);
        self.all = all;
    }

    /// Forgets what somebody ended.
    pub fn put_away(&mut self, kind: Option<Kind>) {
        self.all.retain(|it| it.state != State::Stopped || kind.is_some_and(|kind| kind != it.kind));
    }

    /// Forgets one that never ran, so there is no end to tell of.
    pub fn forget(&mut self, kind: Kind) {
        self.all.retain(|it| it.kind != kind);
    }
}

/// Something that the user wants to start.
#[derive(Clone, Debug, PartialEq)]
pub enum Start {
    Goal { text: String, turns: u64 },
    Loop { text: String, every: u64, runs: u64 },
}

impl Start {
    /// What is wrong with the text. Hermes would take some words as an order, and mean something else than the user.
    pub fn problem(&self) -> Option<&'static str> {
        let (text, is_loop) = match self {
            Self::Goal { text, .. } => (text, false),
            Self::Loop { text, .. } => (text, true),
        };
        // Hermes reads long dashes as these too, since some keyboards make them: `get_command_args`.
        let is_option = |word: &str| {
            let word = word.replace("——", "--").replace('—', "--").replace('–', "-");
            matches!(&*word, "--times" | "--until" | "--forever" | "--later")
        };
        match () {
            _ if text.trim().is_empty() => Some(""),
            _ if text.trim_start().starts_with('/') => Some("Hermes would take this for a command."),
            _ if is_loop && text.split_whitespace().any(is_option) => {
                Some("Hermes would take a word such as “--times” for an option.")
            }
            _ => None,
        }
    }

    /// The command that makes it, as its name and what comes after that.
    pub fn command(&self) -> (&'static str, String) {
        match self {
            // What comes after this is never an order such as “pause”.
            Self::Goal { text, .. } => ("goal", format!("-- {}", text.trim())),
            Self::Loop { text, every, runs } => {
                ("loop", format!("{} {} --times {runs}", span(*every), text.trim()))
            }
        }
    }
}

/// A pause between two runs, as Hermes reads and writes it.
pub fn span(seconds: u64) -> String {
    let parts = [(seconds / 3600, "h"), (seconds / 60 % 60, "m"), (seconds % 60, "s")];
    let parts = parts.iter().filter(|(count, _)| *count > 0);
    parts.map(|(count, unit)| format!("{count}{unit}")).collect()
}

/// The same for a person, after the word “every”.
fn every(seconds: u64) -> String {
    if seconds == DAY { "day".into() } else { span(seconds) }
}

/// What a turn is about that Hermes began by itself, by the first line of its message.
pub fn brief(line: &str) -> Option<String> {
    let line = line.trim().to_lowercase();
    if let Some(rest) = line.strip_prefix("[/loop wakeup #") {
        let run = rest.split(|it: char| !it.is_ascii_digit()).next().filter(|it| !it.is_empty())?;
        return Some(format!("Run {run} of the loop"));
    }
    let rest = line.strip_prefix("[continuing toward your standing goal");
    match rest {
        Some(rest) if rest.contains("gate failed") => {
            Some("Goes on with the goal, since a check failed".into())
        }
        Some(_) => Some("Goes on with the goal".into()),
        None if line.starts_with("[checking the blocker on your paused goal") => {
            Some("Looks again at what holds up the goal".into())
        }
        None => None,
    }
}

/// Whether a loop sent the message that Hermes calls this.
pub fn is_run(submission: &str) -> bool {
    submission.starts_with("[\"loop-tick\"")
}

/// Whether a goal or a loop sent the message that Hermes calls this. Its words don't say it, since anybody can write
/// them.
pub fn is_own_turn(submission: &str) -> bool {
    submission.starts_with("[\"goal-continuation\"") || is_run(submission)
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}

/// A number, where 0 stands for none.
fn number(value: &Value, name: &str) -> Option<u64> {
    value[name].as_f64().filter(|it| *it >= 1.).map(|it| it as u64)
}

/// A reason on one line, without its end if that is long.
fn short(reason: &str) -> String {
    let mut line = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((end, _)) = line.char_indices().nth(MAX_REASON) {
        line.truncate(end);
        line.push('…');
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::{self, letters};
    use proptest::prelude::*;
    use serde_json::json;

    proptest! {
        #[test]
        fn a_reason_loses_only_its_end(text in random::text(&["[/loop wakeup #", "7", "[Continuing toward"]), times in 1..40_usize) {
            let text = text.repeat(times);
            let line = short(&text);
            prop_assert!(line.chars().count() <= MAX_REASON + 1 && line.lines().count() <= 1);
            let all = letters(&text);
            match letters(&line).strip_suffix('…') {
                Some(kept) => prop_assert!(all.starts_with(kept)),
                None => prop_assert_eq!(letters(&line), all),
            }
            brief(&text);
        }
    }

    fn goal(status: &str, more: Value) -> Value {
        let mut goal = json!({
            "title": "Make all tests pass", "status": status, "turns_used": 3, "max_turns": 20,
            "contract": {}, "subgoals": [], "gates": [],
        });
        more.as_object().unwrap().iter().for_each(|(key, value)| goal[key] = value.clone());
        json!({"control": {"goal": goal, "loop": null, "heartbeat": null, "revision": "1", "updated_at": 1.0}})
    }

    fn repeated(status: &str, more: Value) -> Value {
        let mut known = json!({
            "prompt": "Look at the build", "status": status, "mode": "interval", "interval_seconds": 300,
            "current_delay": 300.0, "times": 10, "until": "", "max_ticks": 100, "ticks_fired": 3,
            "awaiting_response": false, "deferred_by_goal": false,
        });
        more.as_object().unwrap().iter().for_each(|(key, value)| known[key] = value.clone());
        json!({"control": {"goal": null, "loop": known, "heartbeat": null, "revision": "1", "updated_at": 1.0}})
    }

    fn own(answer: &Value) -> Own {
        Owns::parse(answer).unwrap().all()[0].clone()
    }

    #[test]
    fn says_how_far_a_goal_is() {
        let on = own(&goal("active", json!({})));
        assert_eq!(on.words(true, false), "Goes on by itself");
        assert_eq!((on.progress(true), on.progress(false)), ("Turn 4 of 20".into(), "3 of 20 turns".into()));
        assert!(on.words(false, true).starts_with("No turn runs now. It can go on by itself"));
        // The turn after the last one doesn't start.
        let last = own(&goal("active", json!({"turns_used": 20})));
        assert_eq!(last.progress(true), "Turn 20 of 20");
        let waits = own(&goal(
            "active",
            json!({"wait_barrier": {"type": "pid", "target": 7, "reason": "the build"}}),
        ));
        assert_eq!((waits.words(false, true), waits.is_on()), ("Waits: the build".into(), true));
    }

    #[test]
    fn says_why_a_goal_does_not_go_on() {
        let paused = |reason: &str| own(&goal("paused", json!({"paused_reason": reason})));
        let words = |reason: &str| paused(reason).words(false, true);
        assert_eq!(words("user-paused"), "Paused");
        assert_eq!(paused("user-paused").words(true, false), "Paused. This turn is the last one.");
        assert_eq!(words("turn budget exhausted (20/20)"), "Paused at its limit");
        assert_eq!(
            words("Interrupted by user. Use /goal resume to continue."),
            "Paused, since its turn was interrupted"
        );
        assert_eq!(words("waiting on you: the password\nof the router"), {
            "Needs your answer: the password of the router"
        });
        assert!(paused("waiting on you: it").needs_user() && !paused("user-paused").needs_user());
        assert_eq!(
            words("judged unachievable: no such file"),
            "Paused, since it can't be done: no such file"
        );
        assert_eq!(words("judge returned nonsense"), "Paused: judge returned nonsense");
        let done = own(&goal("done", json!({"last_reason": "All 212 tests pass."})));
        assert_eq!((done.words(false, true), done.is_over()), ("Done: All 212 tests pass.".into(), true));
    }

    #[test]
    fn says_how_far_a_loop_is() {
        let on = own(&repeated("active", json!({})));
        assert_eq!(on.words(false, true), "Every 5m, by itself");
        // A turn of the user isn't one of its runs.
        assert_eq!((on.progress(true), on.progress(false)), ("3 of 10 runs".into(), "3 of 10 runs".into()));
        assert_eq!(
            own(&repeated("active", json!({"awaiting_response": true}))).progress(true),
            "Run 3 of 10"
        );
        let own_pace = own(&repeated("active", json!({"mode": "self_paced", "times": 0, "max_ticks": 0})));
        assert_eq!(own_pace.words(false, true), "Runs by itself again and again, without a limit");
        assert_eq!(own_pace.progress(false), "3 runs");
        let done =
            |reason: &str| own(&repeated("done", json!({"last_stop_reason": reason}))).words(false, true);
        assert_eq!(done("completed the requested 10 runs"), "Done");
        assert_eq!(done("stop condition met: it is green"), "Done: it is green");
        let paused = own(&repeated("paused", json!({"paused_reason": "tick budget exhausted (100/100)"})));
        assert_eq!(paused.words(false, true), "Paused at its limit");
        let behind = own(&repeated("active", json!({"deferred_by_goal": true})));
        assert_eq!(behind.words(false, true), "Waits: the goal comes first");
    }

    #[test]
    fn says_what_more_it_costs() {
        let resumes = |used: u64| own(&goal("paused", json!({"turns_used": used}))).what_resumes();
        assert_eq!(resumes(3), "Goes on at once, for up to 17 more turns");
        // Then Hermes counts from the beginning.
        assert_eq!(resumes(20), "Goes on at once, for up to 20 more turns");
        let paused = own(&repeated("paused", json!({"ticks_fired": 9})));
        assert_eq!(paused.what_resumes(), "The next run starts at once, and is the last one");
    }

    #[test]
    fn what_is_gone_was_stopped_unless_it_was_over() {
        let none =
            || Owns::parse(&json!({"control": {"goal": null, "loop": null, "heartbeat": null}})).unwrap();
        let mut owns = Owns::default();
        owns.update(Owns::parse(&goal("active", json!({}))).unwrap());
        assert!(owns.has_active_goal() && owns.open().is_some());
        owns.update(none());
        assert_eq!(owns.all()[0].words(false, true), "Stopped");
        assert!(owns.open().is_none() && !owns.has_active_goal());
        // It stays until the user has seen it.
        owns.update(none());
        assert_eq!(owns.all().len(), 1);
        owns.put_away(Some(Kind::Loop));
        assert_eq!(owns.all().len(), 1);
        owns.put_away(Some(Kind::Goal));
        assert_eq!(owns, Owns::default());
        owns.update(Owns::parse(&goal("done", json!({}))).unwrap());
        owns.update(none());
        assert_eq!(owns, Owns::default());
        // An answer without it says nothing.
        assert_eq!(Owns::parse(&json!({"ok": true})), None);
    }

    #[test]
    fn a_loop_that_is_over_does_not_end_the_heartbeat() {
        let owns = |status: &str, has_heartbeat: bool| {
            let mut answer = repeated(status, json!({}));
            if has_heartbeat {
                let heartbeat = json!({"prompt": "Hi", "status": "paused", "interval_seconds": 60});
                answer["control"]["heartbeat"] = heartbeat;
            }
            Owns::parse(&answer).unwrap()
        };
        assert!(!owns("done", true).can_end(Kind::Loop) && owns("done", true).can_end(Kind::Heartbeat));
        assert!(owns("done", false).can_end(Kind::Loop) && owns("paused", true).can_end(Kind::Loop));
    }

    #[test]
    fn hermes_takes_the_text_as_it_is_meant() {
        let goal = |text: &str| Start::Goal { text: text.into(), turns: 10 };
        assert_eq!(goal(" pause the cron ").command(), ("goal", "-- pause the cron".into()));
        assert_eq!(goal("pause the cron --times 3").problem(), None);
        assert_eq!(goal(" ").problem(), Some(""));
        assert!(goal("/clear").problem().is_some());
        let every = |text: &str| Start::Loop { text: text.into(), every: 5400, runs: 3 };
        assert_eq!(every("Look\nat it").command(), ("loop", "1h30m Look\nat it --times 3".into()));
        assert_eq!(every("Look at it").problem(), None);
        let long = ["Run it —times 500", "Look ——until it ends", "Look ––later"];
        assert_eq!(every("Look at it — and at the rest").problem(), None);
        for wrong in
            ["Look --until it ends", "--forever young", "Run it --times 9", "/loop stop"].iter().chain(&long)
        {
            assert!(every(wrong).problem().is_some(), "{wrong}");
        }
    }

    #[test]
    fn knows_the_turns_that_nobody_sent() {
        assert_eq!(brief("[/loop wakeup #12, every 5m]").as_deref(), Some("Run 12 of the loop"));
        assert_eq!(brief("[Continuing toward your standing goal]").as_deref(), Some("Goes on with the goal"));
        assert_eq!(brief("[/loop wakeup #]"), None);
        assert_eq!(brief("[Continuing toward this kanban task]"), None);
        assert!(is_own_turn(r#"["goal-continuation","agent:main:local","1:2"]"#));
        assert!(!is_own_turn("0b1c") && !is_own_turn(r#"["bot-dm","x"]"#));
    }
}
