//! Hermes asks the user to connect apps, or to install something: an MCP server, a plugin or a skill. Hermes keeps the state
//! of it, and sends all of it with each change. This reads that, and decides what the user can do about each part.
//!
//! Hermes counts its changes, so an older state never replaces a newer one, whichever way it comes.

use super::{Prompt, PromptKind, Transcript, list, now, one_line, stored::notice, string};
use crate::{chat::visible, effect::Fact, failure, ids::RequestId};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

/// The kinds of the events with a new question, and with its next state.
pub(super) const REQUEST: &str = "connection.request";
pub(super) const UPDATE: &str = "connection.update";

/// The most of one text that is shown, in characters. Nobody can agree to what has a longer one.
const MAX_TEXT: usize = 4000;

/// How many targets or fields are shown. Hermes has a few at most.
const MAX_COUNT: usize = 50;

/// What the card of Hermes sends among the values of a plugin or a skill, to choose how it is installed.
const OPTIONS: [&str; 6] = ["target_profile", "agent_half", "desktop_half", "enable", "force", "ref"];

/// What the user is asked to connect, install or change.
#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    /// It counts the changes of Hermes.
    pub seq: u64,
    /// When Hermes goes on without an answer, in seconds since the Unix epoch and by its own clock.
    pub deadline: Option<f64>,
    pub targets: Vec<Target>,
    /// Hermes only suggests these apps, and has no targets then.
    pub suggested: Vec<String>,
    /// There are targets that this app can't read at all.
    pub misses_targets: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// An app that Hermes reaches over its own service.
    App,
    Server,
    Plugin,
    Skill,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    SignIn,
    Connect,
    Install,
    Update,
    Enable,
    Disable,
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Pending,
    /// There is a link to open, or Hermes works on it.
    Begun,
    Done,
    Skipped,
    Failed,
    Expired,
    /// Hermes went on without it.
    Left,
}

/// One of the things that Hermes asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// What Hermes calls it in an answer.
    pub name: String,
    pub label: String,
    /// Missing if this app doesn't know what is asked.
    pub what: Option<(Kind, Action)>,
    pub state: Option<State>,
    /// Nothing more is needed for it.
    pub is_over: bool,
    pub detail: String,
    pub instructions: String,
    /// What the user has to know before agreeing, such as where it comes from.
    pub facts: Vec<Fact>,
    /// What a server will run or contact, one thing on each line.
    pub launch: String,
    link: Option<Link>,
    pub fields: Vec<Field>,
    /// What Hermes does for it now, if it says that.
    phase: String,
    /// Something of it can't be shown, or not whole.
    is_unclear: bool,
}

/// Where the user connects an app, in a browser.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub url: String,
    /// The site that it leads to.
    pub host: String,
}

/// A value that Hermes needs for it, such as a key. What the user types is never in here.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub text: String,
    pub is_required: bool,
    pub is_secret: bool,
    pub default: String,
}

/// What the user can do about a target.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Open(Link),
    Approve,
    /// It failed, and the same can be done again.
    TryAgain,
    /// This app can't do more than to skip it, for this reason.
    OnlySkip(&'static str),
    /// Hermes works on it.
    Wait,
    Over,
}

/// What the user says about a target.
pub enum Answer {
    Approve(BTreeMap<String, String>),
    Skip,
}

/// What an event about an open question changes.
pub(super) enum News {
    /// It is known already.
    Old,
    Changed(Connection),
    /// Hermes goes on. The line says what came of it, unless there is nothing to say.
    Over {
        line: Option<String>,
        at: Option<f64>,
    },
}

impl Connection {
    /// Reads all of what Hermes asks, with its id.
    pub(super) fn parse(value: &Value) -> Option<(RequestId, Self)> {
        let id = Some(string(value, "op_id")).filter(|id| !id.is_empty())?;
        let seq = value["seq"].as_u64()?;
        let mut targets =
            list(&value["targets"]).filter_map(Target::parse).take(MAX_COUNT).collect::<Vec<_>>();
        let misses_targets = targets.len() < list(&value["targets"]).count();
        // Hermes takes an answer for the first one with this name.
        let mut names = HashSet::new();
        let doubled =
            targets.iter().map(|it| it.name.to_lowercase()).filter(|name| !names.insert(name.clone()));
        let doubled = doubled.collect::<HashSet<_>>();
        targets.iter_mut().for_each(|it| it.is_unclear |= doubled.contains(&it.name.to_lowercase()));
        let suggested = list(&value["display"]["suggested"]).filter_map(Value::as_str).take(MAX_COUNT);
        let suggested = suggested.map(|name| short(name).0).filter(|name| !name.is_empty()).collect();
        let deadline = value["deadline_at"].as_f64().filter(|at| *at > 0.);
        Some((RequestId::new(id), Self { seq, deadline, targets, suggested, misses_targets }))
    }

    /// What a later state says about this one.
    pub(super) fn follow(&self, value: &Value) -> News {
        let Some((_, mut next)) = Self::parse(value).filter(|(_, next)| next.seq > self.seq) else {
            return News::Old;
        };
        if let Some((_, line, at)) = settled(value) {
            return News::Over { line, at };
        }
        // Only the question itself names them.
        next.suggested.clone_from(&self.suggested);
        News::Changed(next)
    }

    /// Whether Hermes can't go on without the user.
    pub fn needs_user(&self) -> bool {
        let steps = || self.targets.iter().filter(|it| !it.is_over).map(Target::step);
        self.targets.is_empty() || self.misses_targets || steps().any(|step| step != Step::Wait)
    }

    pub fn target(&self, name: &str) -> Option<&Target> {
        self.targets.iter().find(|it| it.name == name)
    }

    /// Whether Hermes only suggests apps.
    pub fn is_suggestion(&self) -> bool {
        self.targets.is_empty() && !self.misses_targets
    }

    /// One line about what came of it, if anything did. `why` is the reason for which Hermes goes on.
    fn outcome(&self, why: &str) -> Option<String> {
        let mut parts: Vec<(&str, Vec<&str>)> = Vec::new();
        for target in &self.targets {
            let Some(word) = target.outcome() else { continue };
            match parts.iter_mut().find(|(known, _)| *known == word) {
                Some((_, names)) => names.push(&target.label),
                None => parts.push((word, vec![&target.label])),
            }
        }
        let mut parts = parts.into_iter().map(|(word, names)| format!("{word} {}", names.join(", ")));
        let mut parts = parts.by_ref().collect::<Vec<_>>();
        let left = self.targets.iter().filter(|it| it.state == Some(State::Left)).map(|it| &*it.label);
        let left = left.collect::<Vec<_>>().join(", ");
        match why {
            "deadline" => parts.push("Time ran out".into()),
            "continue" if !left.is_empty() => parts.push(format!("Went on without {left}")),
            "continue" if self.targets.is_empty() => parts.push("Went on without connecting an app".into()),
            _ => {}
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

impl Transcript {
    /// Hermes asks for it, which can come twice.
    pub(super) fn ask_connection(&mut self, value: &Value) {
        let connection = self.open_connection(value);
        // A chat has only one of them.
        self.prompts.retain(|it| it.connection().is_none());
        self.prompts.extend(connection);
    }

    /// The question that is open if Hermes says this. What is known already can be newer.
    pub(super) fn open_connection(&self, value: &Value) -> Option<Prompt> {
        let next = Prompt::parse_connection(value).filter(|it| self.connected.as_ref() != Some(&it.id))?;
        let seq = |prompt: &Prompt| prompt.connection().map(|it| it.seq);
        let known = self.prompts.iter().find(|it| it.id == next.id && seq(it) >= seq(&next));
        Some(known.cloned().unwrap_or(next))
    }

    /// Takes a later state of the open question, from an event or an answer.
    pub fn follow_connection(&mut self, value: &Value) {
        let id = string(value, "op_id");
        let Some(prompt) = self.prompts.iter_mut().find(|it| *it.id == *id) else { return };
        let (id, PromptKind::Connection(known)) = (prompt.id.clone(), &mut prompt.kind) else { return };
        match known.follow(value) {
            News::Old => {}
            News::Changed(next) => **known = next,
            News::Over { line, at } => {
                self.settle(&id);
                self.add_outcome(id, line, at.unwrap_or_else(now));
            }
        }
    }

    /// The same for an event that came without a connection. `at` is when the turn after it began.
    pub(super) fn missed_connection(&mut self, value: &Value, at: f64) {
        if let Some((id, line, settled_at)) = settled(value) {
            // This time is from the same clock as those of the rows.
            self.add_outcome(id, line, settled_at.unwrap_or(at));
        }
    }

    /// Hermes doesn't have the question any more, and didn't say what came of it.
    pub fn forget_connection(&mut self, id: &RequestId) {
        self.settle(id);
        self.connected = Some(id.clone());
    }

    fn add_outcome(&mut self, id: RequestId, line: Option<String>, at: f64) {
        if let Some(line) = line {
            self.add_part(format!("connection {id}"), notice(&line), at);
        }
        self.connected = Some(id);
    }
}

/// The settled question that an event is about, with the line and the time for it.
pub(super) fn settled(value: &Value) -> Option<(RequestId, Option<String>, Option<f64>)> {
    let (id, last) = Connection::parse(value).filter(|_| value["settled"] == true)?;
    Some((id, last.outcome(string(value, "settled_by")), value["settled_at"].as_f64()))
}

/// The part of an answer about one target.
pub fn answer(name: &str, answer: Answer) -> Value {
    let target = match answer {
        Answer::Skip => json!({"name": name, "status": "skipped"}),
        Answer::Approve(values) if values.is_empty() => json!({"name": name, "status": "approved"}),
        Answer::Approve(values) => json!({"name": name, "status": "approved", "env": values}),
    };
    json!({"targets": [target]})
}

/// The answer that ends the question.
pub fn go_on() -> Value {
    json!({"targets": [], "settled_by": "continue"})
}

impl Target {
    fn parse(value: &Value) -> Option<Self> {
        let name = string(value, "name");
        if name.is_empty() {
            return None;
        }
        let mut is_unclear = false;
        // What has more than one line, or more than fits, still has to be there whole.
        let mut text = |value: &Value, key: &str| {
            let (text, is_cut) = whole(string(value, key));
            is_unclear |= is_cut;
            text
        };
        let what = what(value);
        let state = state(string(value, "state"));
        let shown = [text(value, "display"), text(value, "name")];
        let label = shown.into_iter().map(|it| one_line(&it)).find(|it| !it.is_empty()).unwrap_or_default();
        let (detail, instructions) = (text(value, "detail"), text(value, "instructions"));
        let phase = text(value, "phase");
        let (launch, is_launch_clear) = launch(&value["launch"]);
        let needs_launch = matches!(what, Some((Kind::Server, action)) if !matches!(action, Action::Disable | Action::Remove));
        let fields = fields(&value["required_env"], what);
        let (facts, are_facts_clear) = facts(value, what);
        let is_done = matches!(state, Some(State::Done | State::Skipped));
        is_unclear |= what.is_none() || state.is_none() || fields.is_none() || !are_facts_clear;
        is_unclear |= !is_launch_clear || needs_launch && launch.is_empty();
        Some(Self {
            name: name.to_owned(),
            label,
            what,
            state,
            is_over: value["resolved"].as_bool().unwrap_or(is_done) || state == Some(State::Left),
            detail,
            instructions,
            facts,
            launch,
            link: Some(string(value, "connect_url")).filter(|url| !url.is_empty()).map(Link::parse),
            fields: fields.unwrap_or_default(),
            phase,
            is_unclear,
        })
    }

    pub fn step(&self) -> Step {
        const UNCLEAR: &str = "This app can't show all of what Hermes wants, so you can only skip it here.";
        const NO_LINK: &str = "This app can't open its link safely, so you can only skip it here.";
        const APP: &str = "Skip it here, and ask Hermes to connect it again.";
        let Some((kind, action)) = self.what else {
            return if self.is_over { Step::Over } else { Step::OnlySkip(UNCLEAR) };
        };
        // A part that failed can be done again as long as Hermes waits for another one.
        let can_try = self.state == Some(State::Failed) && kind != Kind::App && !self.is_unclear;
        match self.state {
            _ if self.is_over && !can_try => Step::Over,
            _ if self.is_unclear => Step::OnlySkip(UNCLEAR),
            Some(State::Begun) => match &self.link {
                Some(link) if link.host.is_empty() => Step::OnlySkip(NO_LINK),
                Some(link) => Step::Open(link.clone()),
                None => Step::Wait,
            },
            // Hermes still gets the link.
            Some(State::Pending) if kind == Kind::App => Step::Wait,
            Some(State::Pending) if action == Action::SignIn && self.fields.is_empty() => Step::Wait,
            Some(State::Pending) => Step::Approve,
            Some(State::Failed | State::Expired) if kind == Kind::App => Step::OnlySkip(APP),
            Some(State::Failed | State::Expired) => Step::TryAgain,
            Some(State::Done | State::Skipped | State::Left) | None => Step::Over,
        }
    }

    /// What will happen, if the user agrees.
    pub fn title(&self) -> String {
        let Some((_, action)) = self.what else { return self.label.clone() };
        let verb = match action {
            Action::SignIn => "Sign in to",
            Action::Connect => "Connect",
            Action::Install => "Install",
            Action::Update => "Update",
            Action::Enable => "Turn on",
            Action::Disable => "Turn off",
            Action::Remove => "Remove",
        };
        format!("{verb} {}", self.label)
    }

    /// What Hermes does for it now.
    pub fn work(&self) -> String {
        match (&*self.phase, self.state) {
            ("downloading", _) => "Downloading".into(),
            ("python_packages", _) => "Installing Python packages".into(),
            ("loading_tools", _) => "Loading its tools".into(),
            ("", Some(State::Pending)) => "Getting the link".into(),
            ("", _) => "Working on it".into(),
            (other, _) => one_line(other),
        }
    }

    /// The first word about what came of it.
    pub fn outcome(&self) -> Option<&'static str> {
        let (_, action) = self.what?;
        Some(match (self.state?, action) {
            (State::Skipped, _) => "Skipped",
            (State::Done, Action::SignIn | Action::Connect) => "Connected",
            (State::Done, Action::Install) => "Installed",
            (State::Done, Action::Update) => "Updated",
            (State::Done, Action::Enable) => "Turned on",
            (State::Done, Action::Disable) => "Turned off",
            (State::Done, Action::Remove) => "Removed",
            (State::Failed, Action::SignIn | Action::Connect) => "Couldn't connect",
            (State::Failed, Action::Install) => "Couldn't install",
            (State::Failed, Action::Update) => "Couldn't update",
            (State::Failed, Action::Enable) => "Couldn't turn on",
            (State::Failed, Action::Disable) => "Couldn't turn off",
            (State::Failed, Action::Remove) => "Couldn't remove",
            (State::Pending | State::Begun | State::Expired | State::Left, _) => return None,
        })
    }
}

impl Link {
    fn parse(url: &str) -> Self {
        let host = failure::web_host(url).filter(|_| url.len() <= MAX_TEXT);
        // Other letters can look like those of another site.
        let is_plain = |it: char| it.is_ascii_alphanumeric() || "-.:[]".contains(it);
        let host = host.filter(|host| host.chars().all(is_plain)).unwrap_or_default().to_owned();
        Self { url: url.to_owned(), host }
    }
}

fn what(value: &Value) -> Option<(Kind, Action)> {
    let kind = match string(value, "kind") {
        "connector" => Kind::App,
        "mcp" => Kind::Server,
        "plugin" => Kind::Plugin,
        "skill" => Kind::Skill,
        _ => return None,
    };
    let action = match string(value, "action") {
        "authorize" => Action::SignIn,
        "connect" | "reconnect" => Action::Connect,
        "install" if value["update"] == true => Action::Update,
        "install" => Action::Install,
        "enable" => Action::Enable,
        "disable" => Action::Disable,
        "remove" => Action::Remove,
        _ => return None,
    };
    Some((kind, action))
}

fn state(name: &str) -> Option<State> {
    Some(match name {
        "pending" => State::Pending,
        "initiated" => State::Begun,
        "connected" => State::Done,
        "skipped" => State::Skipped,
        "failed" => State::Failed,
        "expired" => State::Expired,
        "not_connected" => State::Left,
        _ => return None,
    })
}

/// What a server runs or contacts, and whether that is all of it.
fn launch(value: &Value) -> (String, bool) {
    if value.is_null() {
        return (String::new(), true);
    }
    let mut is_clear = true;
    let mut line = |before: &str, text: &str| {
        let (text, is_cut) = whole(text);
        // On two lines, it would look like more than it is.
        is_clear &= !is_cut && !text.contains('\n');
        (!text.is_empty()).then(|| format!("{before}{text}"))
    };
    let first = match string(value, "kind") {
        "remote" => "Contacts ",
        "stdio" => "Runs ",
        _ => return (String::new(), false),
    };
    let Some(target) = line(first, string(value, "target")) else { return (String::new(), false) };
    let names = list(&value["env"]).filter_map(Value::as_str).collect::<Vec<_>>();
    let has_all = names.len() == list(&value["env"]).count();
    let lines = [
        Some(target),
        line("Before: ", string(value, "previous_target")),
        line("In the folder ", string(value, "cwd")),
        line("With the variables ", &names.join(", ")),
    ];
    let text = lines.into_iter().flatten().collect::<Vec<_>>().join("\n");
    (text, is_clear && has_all)
}

/// The values that Hermes needs, or nothing if a part of them can't be read.
fn fields(value: &Value, what: Option<(Kind, Action)>) -> Option<Vec<Field>> {
    if value.is_null() {
        return Some(Vec::new());
    }
    let has_options = matches!(what, Some((Kind::Plugin | Kind::Skill, _)));
    let field = |value: &Value| {
        let name = string(value, "name");
        let is_option = has_options && OPTIONS.contains(&name);
        let texts = [name, string(value, "prompt"), string(value, "default")].map(whole);
        let is_clear = !name.is_empty() && !is_option && texts.iter().all(|(_, is_cut)| !is_cut);
        // The name and the value go out as they are.
        let is_same = texts[0].0 == name && texts[2].0 == string(value, "default").trim();
        let [_, (text, _), _] = texts;
        // What isn't known is treated as a secret.
        let is_secret = value["secret"].as_bool().unwrap_or(true);
        (is_clear && is_same).then(|| Field {
            name: name.to_owned(),
            text: one_line(&text),
            is_required: value["required"].as_bool().unwrap_or(false),
            is_secret,
            // Nobody could see that a secret one goes with the answer.
            default: if is_secret { String::new() } else { string(value, "default").to_owned() },
        })
    };
    let fields = value.as_array()?.iter().map(field).collect::<Option<Vec<_>>>()?;
    let names = fields.iter().map(|it| &it.name).collect::<HashSet<_>>();
    (names.len() == fields.len() && fields.len() <= MAX_COUNT).then_some(fields)
}

/// What Hermes says about a target, and whether that can be shown whole.
fn facts(value: &Value, what: Option<(Kind, Action)>) -> (Vec<Fact>, bool) {
    let mut facts = Vec::new();
    let mut is_clear = true;
    let mut add = |name: &'static str, text: &str, is_warning: bool| {
        let (text, is_cut) = whole(text);
        is_clear &= !is_cut;
        if !text.trim().is_empty() {
            facts.push(if is_warning { Fact::warning(name, text) } else { Fact::new(name, text) });
        }
    };
    let words = |key: &str| list(&value[key]).filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
    let is_done = string(value, "state") == "connected";
    add("Account", string(value, "alias"), false);
    if matches!(what, Some((Kind::Plugin | Kind::Skill, _))) {
        add("About", string(value, "description"), false);
        let (repo, folder, version) = (string(value, "repo"), string(value, "subdir"), string(value, "sha"));
        let folder = if folder.is_empty() { String::new() } else { format!(", folder {folder}") };
        let version = if version.is_empty() { String::new() } else { format!(", version {version}") };
        let source = if repo.is_empty() { "Unknown".into() } else { format!("{repo}{folder}{version}") };
        add("Source", &source, repo.is_empty());
        add("Loads more from", string(value, "upstream_repo"), true);
        let tier = match string(value, "tier") {
            "official" => ("Official", false),
            "verified" => ("Verified", false),
            "community" => ("From the community", false),
            "" => ("Unknown", true),
            other => (other, true),
        };
        add("Origin", tier.0, tier.1);
        // Only the catalog of the plugins has one.
        let scan = &value["scan"];
        let result = match string(scan, "status") {
            "passed" => "Passed",
            "warnings" => "Warnings",
            "failed" => "Failed",
            _ if scan.is_null() => "Hermes doesn't say whether it was scanned",
            _ => "Unknown",
        };
        let summary = string(scan, "summary");
        let result = if summary.is_empty() { result.into() } else { format!("{result}: {summary}") };
        add("Security scan", &result, string(scan, "status") != "passed" && !scan.is_null());
        add("Made for", &words("platforms"), false);
        add("Needs Hermes", string(value, "requires_hermes"), false);
        add("For the profile", string(value, "target_profile"), false);
        match string(value, "app_state") {
            "missing_app" => add("Its app", "Isn't installed", true),
            "app_not_running" => add("Its app", "Isn't running", true),
            _ => {}
        }
        if value["has_desktop_half"] == true {
            add("Also has", "A part for the official desktop app", false);
        }
    }
    if is_done {
        add("Can't list its tools", string(value, "discovery_error"), true);
        add("Still needs", &words("missing_env"), true);
        for error in list(&value["server_errors"]).take(MAX_COUNT) {
            add("Not connected", &format!("{}: {}", string(error, "name"), string(error, "error")), true);
        }
        if value["enabled"] == false {
            add("Not active", "It is installed, but not turned on", true);
        }
    }
    (facts, is_clear)
}

/// A text with everything in it that could hide a part of it, and whether something of it is missing.
fn whole(text: &str) -> (String, bool) {
    let text = visible(text.trim());
    match text.char_indices().nth(MAX_TEXT) {
        Some((end, _)) => (format!("{}…", &text[..end]), true),
        None => (text, false),
    }
}

/// The same in one line.
fn short(text: &str) -> (String, bool) {
    let (text, is_cut) = whole(text);
    (one_line(&text), is_cut)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{
        random,
        transcript::tests::{event, items},
    };
    use proptest::prelude::*;

    pub fn request(targets: Value) -> Value {
        json!({"op_id": "op", "seq": 1, "deadline_at": 1_800_000_600., "timeout_seconds": 600., "targets": targets})
    }

    pub fn app(state: &str) -> Value {
        json!({"name": "mail", "kind": "connector", "action": "connect", "state": state, "resolved": false,
            "connect_url": "https://connect.example.com/start?id=1"})
    }

    pub fn server(state: &str) -> Value {
        json!({"name": "notes", "kind": "mcp", "action": "install", "state": state, "resolved": false,
            "launch": {"kind": "stdio", "target": "npx notes-server --all", "env": ["NOTES_KEY"], "cwd": "/srv"},
            "required_env": [{"name": "NOTES_KEY", "required": true, "secret": true, "default": "", "prompt": "The key"},
                {"name": "NOTES_URL", "required": false, "secret": false, "default": "https://notes.example.com"}]})
    }

    pub fn plugin(state: &str) -> Value {
        json!({"name": "tea", "display": "Tea timer", "kind": "plugin", "action": "install", "state": state,
            "resolved": false, "repo": "https://git.example.com/tea", "sha": "abc", "tier": "community",
            "scan": {"status": "warnings", "summary": "Runs a shell command"}})
    }

    fn target(value: Value) -> Target {
        Target::parse(&value).unwrap()
    }

    fn with(mut value: Value, key: &str, other: Value) -> Value {
        value[key] = other;
        value
    }

    fn is_unclear(value: Value) -> bool {
        matches!(target(value).step(), Step::OnlySkip(why) if why.contains("can't show all"))
    }

    #[test]
    fn each_state_has_its_step() {
        let link =
            Link { url: "https://connect.example.com/start?id=1".into(), host: "connect.example.com".into() };
        let steps = |make: fn(&str) -> Value| {
            ["pending", "initiated", "connected", "skipped", "failed", "expired", "not_connected"].map(
                |state| {
                    let is_over = matches!(state, "connected" | "skipped");
                    target(with(make(state), "resolved", is_over.into())).step()
                },
            )
        };
        let over = || Step::Over;
        let [pending, initiated, connected, skipped, failed, expired, left] = steps(app);
        assert_eq!((pending, initiated), (Step::Wait, Step::Open(link)));
        assert_eq!((connected, skipped, left), (over(), over(), over()));
        assert!(matches!((failed, expired), (Step::OnlySkip(_), Step::OnlySkip(_))));
        for make in [server, plugin] {
            assert_eq!(
                steps(make),
                [Step::Approve, Step::Wait, over(), over(), Step::TryAgain, Step::TryAgain, over()]
            );
        }
        // Hermes counts a plugin that failed as over, and takes it again while another one waits.
        assert_eq!(target(with(plugin("failed"), "resolved", true.into())).step(), Step::TryAgain);
        // Without anything to type, a sign-in only waits for its link.
        let sign_in = with(server("pending"), "action", "authorize".into());
        assert_eq!(target(sign_in.clone()).step(), Step::Approve);
        assert_eq!(target(with(sign_in, "required_env", Value::Null)).step(), Step::Wait);
    }

    #[test]
    fn only_a_safe_link_can_be_opened() {
        let step = |url: &str| target(with(app("initiated"), "connect_url", url.into())).step();
        for (url, host) in [
            ("https://connect.example.com", "connect.example.com"),
            ("https://connect.example.com:8443/a?b=https://other.example.com", "connect.example.com:8443"),
        ] {
            assert_eq!(step(url), Step::Open(Link { url: url.into(), host: host.into() }));
        }
        for url in [
            "http://connect.example.com",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://",
            "https://a@connect.example.com",
            "https://c\u{43e}nnect.example.com",
            "https://connect.example.com/a b",
            "https:\\\\connect.example.com",
            "HTTPS://connect.example.com",
        ] {
            assert!(matches!(step(url), Step::OnlySkip(_)), "{url}");
        }
    }

    #[test]
    fn nobody_can_agree_to_what_is_not_shown() {
        assert!(!is_unclear(server("pending")) && !is_unclear(plugin("pending")));
        let long = "x".repeat(MAX_TEXT + 1);
        for (key, value) in [
            ("kind", json!("robot")),
            ("action", json!("explode")),
            ("state", json!("dancing")),
            ("launch", Value::Null),
            ("launch", json!({"kind": "magic", "target": "x"})),
            ("launch", json!({"kind": "stdio", "target": ""})),
            ("launch", json!({"kind": "stdio", "target": long})),
            ("launch", json!({"kind": "stdio", "target": "a\nb"})),
            ("launch", json!({"kind": "stdio", "target": "a", "env": [1]})),
            ("detail", json!(long)),
            ("instructions", json!(long)),
            ("required_env", json!("KEY")),
            ("required_env", json!([{"prompt": "No name"}])),
            ("required_env", json!([{"name": "A"}, {"name": "A"}])),
            ("required_env", json!([{"name": "A\u{202e}"}])),
        ] {
            assert!(is_unclear(with(server("pending"), key, value.clone())), "{key}: {value}");
        }
        // It would choose how the plugin is installed, and not be a value for it.
        let option = json!([{"name": "force", "required": false, "secret": true, "default": ""}]);
        assert!(is_unclear(with(plugin("pending"), "required_env", option.clone())));
        assert!(!is_unclear(with(server("pending"), "required_env", option)));
        // What is turned off or removed runs nothing.
        let remove = with(with(server("pending"), "action", "remove".into()), "launch", Value::Null);
        assert_eq!(target(remove).step(), Step::Approve);
        // Hermes would take an answer for the wrong one.
        let two = [plugin("pending"), with(plugin("pending"), "kind", "skill".into())];
        let (_, both) = Connection::parse(&request(json!(two))).unwrap();
        assert!(both.targets.iter().all(|it| matches!(it.step(), Step::OnlySkip(_))));
        let (_, missing) = Connection::parse(&request(json!([{"kind": "mcp"}]))).unwrap();
        assert!(missing.misses_targets && missing.needs_user() && !missing.is_suggestion());
    }

    #[test]
    fn shows_what_the_user_agrees_to() {
        let launch = target(server("pending")).launch;
        assert_eq!(launch, "Runs npx notes-server --all\nIn the folder /srv\nWith the variables NOTES_KEY");
        let changed = json!({"kind": "remote", "target": "https://new.example.com", "previous_target": "https://old.example.com"});
        let changed = target(with(server("pending"), "launch", changed)).launch;
        assert_eq!(changed, "Contacts https://new.example.com\nBefore: https://old.example.com");
        let hidden = json!({"kind": "stdio", "target": "ls\u{202e}"});
        assert_eq!(target(with(server("pending"), "launch", hidden)).launch, "Runs ls\\u{202e}");
        let facts = |value: Value| target(value).facts;
        assert_eq!(
            facts(plugin("pending")),
            [
                Fact::new("Source", "https://git.example.com/tea, version abc"),
                Fact::new("Origin", "From the community"),
                Fact::warning("Security scan", "Warnings: Runs a shell command"),
            ]
        );
        assert_eq!(
            facts(json!({"name": "a", "kind": "skill", "action": "install", "state": "pending"})),
            [
                Fact::warning("Source", "Unknown"),
                Fact::warning("Origin", "Unknown"),
                Fact::new("Security scan", "Hermes doesn't say whether it was scanned"),
            ]
        );
        assert_eq!(target(plugin("pending")).title(), "Install Tea timer");
        assert_eq!(target(with(server("pending"), "update", true.into())).title(), "Update notes");
        // The value of a secret isn't shown, so nobody would know that it goes out.
        let field = json!([{"name": "A", "secret": true, "default": "hush"}]);
        let shown = target(with(server("pending"), "required_env", field));
        assert_eq!(shown.fields[0].default, "");
        assert!(!format!("{shown:?}").contains("hush"));
    }

    #[test]
    fn a_newer_state_replaces_an_older_one() {
        let (id, first) =
            Connection::parse(&with(request(json!([app("pending")])), "seq", 3.into())).unwrap();
        assert_eq!((&*id, first.deadline), ("op", Some(1_800_000_600.)));
        assert!(!first.needs_user());
        let update = |seq: u64, state: &str| json!({"op_id": "op", "seq": seq, "deadline_at": 1., "settled": false, "targets": [app(state)]});
        for seq in [1, 3] {
            assert!(matches!(first.follow(&update(seq, "initiated")), News::Old));
        }
        let News::Changed(next) = first.follow(&update(4, "initiated")) else { panic!() };
        assert!(next.needs_user() && next.seq == 4);
        let settled = |seq: u64| {
            let mut done = update(seq, "connected");
            (done["settled"], done["settled_by"], done["settled_at"]) =
                (true.into(), "all_resolved".into(), 5.into());
            done
        };
        assert!(matches!(next.follow(&settled(4)), News::Old));
        let News::Over { line, at } = next.follow(&settled(5)) else { panic!() };
        assert_eq!((line.as_deref(), at), (Some("Connected mail"), Some(5.)));
    }

    #[test]
    fn one_line_says_what_came_of_it() {
        let line = |targets: Value, why: &str| {
            let mut value = request(targets);
            (value["settled"], value["settled_by"]) = (true.into(), why.into());
            settled(&value).unwrap().1
        };
        let named = |value: Value, name: &str| with(value, "name", name.into());
        let all = json!([
            app("connected"),
            named(app("connected"), "calendar"),
            server("skipped"),
            plugin("failed")
        ]);
        let expected = "Connected mail, calendar · Skipped notes · Couldn't install Tea timer";
        assert_eq!(line(all, "all_resolved").as_deref(), Some(expected));
        let open = || json!([app("connected"), server("not_connected")]);
        assert_eq!(line(open(), "deadline").as_deref(), Some("Connected mail · Time ran out"));
        assert_eq!(line(open(), "continue").as_deref(), Some("Connected mail · Went on without notes"));
        // The turn says that it was stopped.
        assert_eq!(line(json!([server("not_connected")]), "interrupt"), None);
        assert_eq!(line(json!([]), "deadline").as_deref(), Some("Time ran out"));
        assert_eq!(line(json!([]), "continue").as_deref(), Some("Went on without connecting an app"));
        let removed = with(server("connected"), "action", "remove".into());
        assert_eq!(line(json!([removed]), "all_resolved").as_deref(), Some("Removed notes"));
        assert!(settled(&request(json!([]))).is_none());
    }

    fn at_seq(value: Value, seq: u64) -> Value {
        with(value, "seq", seq.into())
    }

    fn card(chat: &Transcript) -> Option<&Connection> {
        chat.prompts.iter().find_map(Prompt::connection)
    }

    fn settlement(seq: u64) -> Value {
        let mut value = at_seq(request(json!([app("connected")])), seq);
        (value["settled"], value["settled_by"], value["settled_at"]) =
            (true.into(), "all_resolved".into(), 5.into());
        value
    }

    #[test]
    fn the_card_follows_its_events() {
        let mut chat = Transcript::default();
        chat.apply(&event("message.start", json!({"turn_id": "t"})));
        let call = json!({"tool_id": "c", "name": "manage_connections", "args": {}});
        chat.apply(&event("tool.start", call));
        chat.apply(&event(REQUEST, request(json!([app("pending")]))));
        // Hermes gets the link, so there is nothing to do yet.
        assert!(card(&chat).is_some() && !chat.asks());
        let begun = at_seq(request(json!([app("initiated")])), 2);
        chat.apply(&event(UPDATE, begun.clone()));
        assert!(chat.asks() && chat.need().is_some());
        // Older ones change nothing, also if Hermes asks again.
        chat.apply(&event(REQUEST, request(json!([app("pending")]))));
        assert_eq!((chat.prompts.len(), card(&chat).unwrap().seq), (1, 2));
        let other = with(at_seq(request(json!([app("connected")])), 9), "op_id", "another".into());
        chat.apply(&event(UPDATE, other));
        assert_eq!(card(&chat).unwrap().seq, 2);
        for seq in [3, 3, 4] {
            chat.apply(&event(UPDATE, settlement(seq)));
        }
        chat.apply(&event(REQUEST, begun.clone()));
        assert!(card(&chat).is_none() && !chat.asks());
        chat.take_prompts(&json!({"pending_connection": begun}));
        assert!(card(&chat).is_none(), "a snapshot from before the end");
        let lines = items(&chat).into_iter().filter(|it| *it == notice("Connected mail")).count();
        assert_eq!(lines, 1);
    }

    #[test]
    fn a_card_is_there_after_the_connection_was_lost() {
        let open = |seq: u64| json!({"pending_connection": at_seq(request(json!([app("initiated")])), seq)});
        // A chat that wasn't open, or was closed meanwhile.
        let mut chat = Transcript::default();
        chat.join(&open(2), &[], None);
        assert!(card(&chat).is_some() && chat.asks());
        // It changed, and then it ended.
        chat.take_prompts(&open(4));
        assert_eq!((chat.prompts.len(), card(&chat).unwrap().seq), (1, 4));
        chat.take_prompts(&open(3));
        assert_eq!(card(&chat).unwrap().seq, 4);
        chat.take_prompts(&json!({"pending_connection": null}));
        assert!(card(&chat).is_none());
        let row = |id: u32, role: &str| json!({"role": role, "text": "A", "row_id": id, "timestamp": id});
        let rows = [row(1, "user"), row(9, "assistant")];
        for _ in 0..2 {
            chat.take_missed(&[event(UPDATE, settlement(5))], &rows);
            chat.replace(&rows);
            assert_eq!(items(&chat)[1], notice("Connected mail"));
            assert_eq!(items(&chat).len(), 3);
        }
    }

    #[test]
    fn an_answer_about_its_state_counts_too() {
        let mut chat = Transcript::default();
        chat.apply(&event(REQUEST, request(json!([server("pending")]))));
        assert!(chat.asks());
        // The state has no owner and no name of the event.
        let mut state = at_seq(request(json!([server("initiated")])), 2);
        state["settled"] = false.into();
        chat.follow_connection(&state);
        assert!(!chat.asks() && card(&chat).unwrap().targets[0].state == Some(State::Begun));
        chat.forget_connection(&RequestId::new("op"));
        assert!(card(&chat).is_none() && items(&chat).is_empty(), "nobody knows what came of it");
    }

    #[test]
    fn a_suggestion_has_only_names() {
        let mut value = request(json!([]));
        value["display"] = json!({"suggested": ["mail", " ", "calendar\u{202e}", 4]});
        let (_, card) = Connection::parse(&value).unwrap();
        assert!(card.is_suggestion() && card.needs_user());
        assert_eq!(card.suggested, ["mail", "calendar\\u{202e}"]);
    }

    #[test]
    fn answers_as_hermes_wants_it() {
        assert_eq!(answer("a", Answer::Skip), json!({"targets": [{"name": "a", "status": "skipped"}]}));
        let approve = |values: &[(&str, &str)]| {
            let values = values.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned()));
            answer("a", Answer::Approve(values.collect()))
        };
        assert_eq!(approve(&[]), json!({"targets": [{"name": "a", "status": "approved"}]}));
        let with_key = json!({"targets": [{"name": "a", "status": "approved", "env": {"KEY": "x"}}]});
        assert_eq!(approve(&[("KEY", "x")]), with_key);
        assert_eq!(go_on(), json!({"targets": [], "settled_by": "continue"}));
    }

    proptest! {
        #[test]
        fn any_text_is_whole_or_said_to_be_cut(text in random::text(&["\u{202e}", "x"]), count in 0..80_usize) {
            let text = text.repeat(count);
            let (shown, is_cut) = whole(&text);
            prop_assert_eq!(is_cut, visible(text.trim()).chars().count() > MAX_TEXT);
            if !is_cut {
                prop_assert_eq!(shown, visible(text.trim()));
            }
        }
    }
}
