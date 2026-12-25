//! Commands that Hermes runs on this computer, for the chats that the user allows it to.
//!
//! Hermes knows this computer in all chats of a connection, so that it can ask. To know it is no permission:
//! this file decides which chat a request is for, and what runs. The user allows it for a chat, or not. Only a
//! chat that has this access gets grants, and only what comes with one runs, in the chat that it was made for.

use crate::{screen, shell, store};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env,
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// How long commands may start with one grant. A command itself may take longer.
const GRANT_TIME: Duration = Duration::from_secs(120);

const DEFAULT_TIMEOUT: u64 = 180;
const MAX_TIMEOUT: u64 = 24 * 60 * 60;

/// The exit code of a script that is not run.
const NOT_RUN: i32 = 126;

/// Hermes' tools that may ask. The others work with files, and Hermes can do that with commands too, so
/// they would only be another way to do the same.
const TOOLS: [&str; 3] = [TERMINAL, SCREEN, PROCESSES];

const TERMINAL: &str = "terminal";

/// The one that sees the screen, and uses the mouse and the keyboard.
pub const SCREEN: &str = "computer_use";

/// It never asks for the access. It looks after commands that run already, and without the access none do.
/// Hermes would ask for it again and again after the user ended the access.
const PROCESSES: &str = "process_manage";

/// Hermes tells its model why something was denied, as "The user declined to let you … (reason)".
const ONLY_COMMANDS: &str = "this app doesn't allow this tool, so use the terminal tool with device=\"user\"";
pub const NOT_LET: &str = "the user does not let this chat use the computer";
pub const NOT_OPEN: &str = "this chat isn't open in the app";
pub const TURNED_OFF: &str = "the user turned this off in the settings of the app";

/// Why a request isn't done, with the code that Hermes knows it by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refusal {
    NotAllowed,
    OtherComputer,
    Failed,
}

impl Refusal {
    pub fn code(self) -> i64 {
        match self {
            Self::NotAllowed => 4403,
            Self::OtherComputer => 4404,
            Self::Failed => 4500,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::NotAllowed => "The user did not allow this.",
            Self::OtherComputer => "This is another computer.",
            Self::Failed => "The command could not be started.",
        }
    }
}

/// What to do with a request of Hermes.
#[derive(Debug, PartialEq)]
pub enum Decision {
    Answer(Result<Value, Refusal>),
    /// Only the user can say it.
    Ask,
    /// It takes a while, and belongs into a thread of its own.
    Run(Command),
}

/// A command that was allowed.
#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    id: String,
    script: shell::Script,
}

/// Which chat has to do something with a request.
#[derive(Debug, PartialEq)]
pub enum Route {
    /// The one with this index.
    Chat(usize),
    /// It may be for a chat that is still being read, which has to be asked again then.
    Wait,
    /// None of them, so this is the answer.
    Answer(Result<Value, Refusal>),
}

/// A chat of the app that a request may be for.
#[derive(Clone, Copy)]
pub struct Candidate<'a> {
    pub session: &'a str,
    pub profile: &'a str,
    /// The user can see it or has a tab of it, and Hermes takes its answers.
    pub is_open: bool,
    /// Hermes may call it something else once it is read.
    pub is_loading: bool,
}

/// What one chat may do on this computer, from when the user turns it on until `close`. A chat without the
/// access has none of these.
#[derive(Clone)]
pub struct Access {
    /// Names what the chat starts, and nothing of another chat.
    owner: String,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    /// What Hermes may start now, by the names that it got for it.
    grants: HashMap<String, Grant>,
    /// The commands that run, by Hermes' names for them.
    running: HashMap<String, Arc<shell::Running>>,
    is_closed: bool,
}

#[derive(Clone, Copy)]
struct Grant {
    end: Instant,
    /// It is for the screen, and allows no other command.
    is_screen: bool,
}

/// Whether commands can run here at all.
pub fn is_supported() -> bool {
    shell::path().is_some()
}

/// Ends all commands of all chats.
pub fn end_all() {
    shell::end_all();
}

/// What Hermes calls this computer. It stays the same, or Hermes would prepare every chat again, and is no
/// secret and no permission.
pub fn id() -> &'static str {
    static ID: LazyLock<String> = LazyLock::new(|| {
        store::device_id().filter(|id| is_id(id)).unwrap_or_else(|| {
            let id = new_id();
            store::save_device_id(id.clone());
            id
        })
    });
    &ID
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Whether Hermes takes it as the id of a computer.
fn is_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.bytes().all(|it| it.is_ascii_alphanumeric() || b"_-".contains(&it))
}

/// What Hermes gets to know, so that its commands fit. It reads files.
pub fn description(id: &str) -> Result<Value> {
    let shell = shell::path().context("There is no bash on this computer.")?;
    let home = env::home_dir().context("There is no home folder.")?;
    let home = home.to_string_lossy();
    let os = if cfg!(target_os = "macos") { "macos" } else { "linux" };
    Ok(json!({
        "device_id": id,
        "mode": "ask",
        "os": os,
        "os_version": shell::os_version().unwrap_or_else(|| os.to_owned()),
        "arch": env::consts::ARCH,
        "hostname": shell::host_name(),
        "username": env::var("USER").unwrap_or_default(),
        "home": home,
        "cwd": home,
        "shell": shell,
        "shell_available": true,
        "temp_dir": env::temp_dir().to_string_lossy(),
        "computer_use": screen::is_supported(),
        "app_version": env!("CARGO_PKG_VERSION"),
    }))
}

/// Tells Hermes that no chat can use the computer any more.
pub fn farewell(id: &str) -> Value {
    json!({"device_id": id, "mode": "off"})
}

/// Whether Hermes wants something from this computer, and not from the user.
pub fn is_request(request: &Value) -> bool {
    request["method"].as_str().is_some_and(|method| method.starts_with("device."))
}

/// Finds the chat that decides about a request, so that each gets one answer. `id` is that of this computer.
pub fn route(request: &Value, id: &str, chats: &[Candidate]) -> Route {
    let params = &request["params"];
    if text(params, "device_id") != id {
        return Route::Answer(Err(Refusal::OtherComputer));
    }
    // Two profiles can have a chat with the same id. An older Hermes doesn't say which one it means.
    let (session, profile) = (text(params, "session_id"), text(params, "profile"));
    let is_in_profile = |chat: &Candidate| profile.is_empty() || chat.profile == profile;
    let meant = chats
        .iter()
        .enumerate()
        .filter(|(_, chat)| !session.is_empty() && chat.session == session && is_in_profile(chat));
    // The name that a chat had before a lost connection may be that of another one now, which was read already.
    let Some((index, chat)) = meant.clone().min_by_key(|(_, chat)| (!chat.is_open, chat.is_loading)) else {
        return match chats.iter().any(|chat| chat.is_loading && is_in_profile(chat)) {
            true => Route::Wait,
            false => Route::Answer(decline(request, NOT_OPEN)),
        };
    };
    if !chat.is_open || meant.clone().any(|(_, other)| other.profile != chat.profile) {
        return Route::Answer(decline(request, NOT_OPEN));
    }
    // What the chat is asked comes after what happened before, which it doesn't know yet.
    match chat.is_loading && request["method"] == "device.authorize" {
        true => Route::Wait,
        false => Route::Chat(index),
    }
}

/// The answer to a request that the user isn't asked about.
pub fn decline(request: &Value, reason: &str) -> Result<Value, Refusal> {
    let is_command = TOOLS.contains(&text(&request["params"], "tool"));
    match decide(None, request) {
        Decision::Answer(answer) if request["method"] != "device.authorize" || !is_command => answer,
        _ => Ok(denied(reason)),
    }
}

pub fn denied(reason: &str) -> Value {
    json!({"denied": true, "reason": reason})
}

/// Decides about a request for a chat, which may have the access or not.
pub fn decide(access: Option<&Access>, request: &Value) -> Decision {
    let params = &request["params"];
    match request["method"].as_str().unwrap_or_default() {
        "device.authorize" => match text(params, "tool") {
            tool if !TOOLS.contains(&tool) => Decision::Answer(Ok(denied(ONLY_COMMANDS))),
            tool => match access {
                Some(access) => Decision::Answer(Ok(access.allow(tool == SCREEN))),
                None if tool == PROCESSES => Decision::Answer(Ok(denied(NOT_LET))),
                None => Decision::Ask,
            },
        },
        "device.exec" => match access {
            Some(access) => access.start(params),
            None => Decision::Answer(Err(Refusal::NotAllowed)),
        },
        "device.cancel" => {
            let is_cancelled = access.is_some_and(|access| access.cancel(text(params, "exec_id")));
            Decision::Answer(Ok(json!({"cancelled": is_cancelled})))
        }
        "device.release" => {
            if let Some(access) = access {
                access.state().grants.remove(text(params, "grant"));
            }
            Decision::Answer(Ok(json!({"released": true})))
        }
        _ => Decision::Answer(Err(Refusal::NotAllowed)),
    }
}

fn text<'a>(params: &'a Value, key: &str) -> &'a str {
    params[key].as_str().unwrap_or_default()
}

impl Access {
    /// Only for a click of the user on what warns about it. From here on, the chat may run commands and use
    /// the screen without another question.
    pub fn new() -> Self {
        Self { owner: uuid::Uuid::new_v4().to_string(), state: Arc::default() }
    }

    /// Takes a command that has a grant.
    fn start(&self, params: &Value) -> Decision {
        let mut state = self.state();
        state.grants.retain(|_, grant| grant.end > Instant::now());
        let id = text(params, "exec_id");
        let grant = state.grants.get(text(params, "grant")).filter(|_| !state.is_closed).copied();
        let Some(grant) = grant.filter(|_| !id.is_empty() && !state.running.contains_key(id)) else {
            return Decision::Answer(Err(Refusal::NotAllowed));
        };
        let (text, input) = match grant.is_screen {
            true => match screen::allowed(text(params, "command")) {
                Some(script) => (script.text, script.input),
                // To say that it isn't allowed would make Hermes ask for another grant.
                None => return Decision::Answer(Ok(output(screen::REFUSED.to_owned(), NOT_RUN, false))),
            },
            false => (text(params, "command").to_owned(), text(params, "stdin")),
        };
        let timeout = params["timeout_s"].as_u64().unwrap_or(DEFAULT_TIMEOUT).clamp(1, MAX_TIMEOUT);
        state.running.insert(id.to_owned(), Arc::default());
        Decision::Run(Command {
            id: id.to_owned(),
            script: shell::Script {
                text,
                folder: params["cwd"].as_str().map(str::to_owned),
                input: input.to_owned(),
                is_login: !grant.is_screen && params["login"].as_bool().unwrap_or(false),
                timeout: Duration::from_secs(timeout),
            },
        })
    }

    /// Ends a command, and says whether there was one.
    fn cancel(&self, id: &str) -> bool {
        let running = self.state().running.get(id).cloned();
        running.iter().for_each(|it| it.cancel());
        running.is_some()
    }

    /// Lets Hermes start what it asked for. It gets a grant for each request and never one that lasts, since
    /// it would use that for commands and the screen alike, and only the scripts of `screen` may run there.
    pub fn allow(&self, is_screen: bool) -> Value {
        let mut state = self.state();
        if state.is_closed {
            return denied(NOT_LET);
        }
        let id = uuid::Uuid::new_v4().to_string();
        state.grants.insert(id.clone(), Grant { end: Instant::now() + GRANT_TIME, is_screen });
        json!({"grant": id, "scope": "once", "expires_in_s": GRANT_TIME.as_secs()})
    }

    /// Takes back what Hermes could start over a connection that is gone. If it still wants to, it asks again. What
    /// runs goes on.
    pub fn forget_grants(&self) {
        self.state().grants.clear();
    }

    /// Runs a command that `decide` let through, and waits for its end.
    pub fn run(&self, command: &Command) -> Result<Value, Refusal> {
        let Some(running) = self.state().running.get(&command.id).cloned() else {
            return Err(Refusal::NotAllowed);
        };
        let result = shell::run(&command.script, &running, &self.owner);
        self.state().running.remove(&command.id);
        let end = result.map_err(|_| Refusal::Failed)?;
        Ok(output(end.output, end.code, end.is_cut))
    }

    /// Whether something of the chat still runs, also in the background.
    pub fn is_running(&self) -> bool {
        !self.state().running.is_empty() || shell::has_any(&self.owner)
    }

    /// Takes everything back, and ends what still runs, also in the background.
    pub fn close(&self) {
        let mut state = self.state();
        state.is_closed = true;
        state.grants.clear();
        let running: Vec<_> = state.running.drain().map(|(_, running)| running).collect();
        drop(state);
        running.iter().for_each(|it| it.cancel());
        shell::end_of(&self.owner);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn output(text: String, code: i32, is_cut: bool) -> Value {
    json!({"output": text, "exit_code": code, "truncated": is_cut})
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const ID: &str = "this-computer";
    const CHAT: &str = "chat-1";

    fn request(method: &str, more: Value) -> Value {
        let mut params = json!({"device_id": ID, "session_id": CHAT});
        params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        json!({"id": "srq-1", "method": method, "params": params})
    }

    fn ask(access: Option<&Access>, tool: &str) -> Decision {
        decide(access, &request("device.authorize", json!({"tool": tool})))
    }

    fn grant(access: &Access) -> String {
        let Decision::Answer(Ok(answer)) = ask(Some(access), TERMINAL) else { panic!() };
        assert_eq!(answer["scope"], "once");
        answer["grant"].as_str().unwrap().to_owned()
    }

    fn exec(access: Option<&Access>, grant: &str, id: &str, command: &str) -> Decision {
        decide(access, &request("device.exec", json!({"grant": grant, "exec_id": id, "command": command})))
    }

    /// Runs a command that goes on for long, and waits until it does.
    fn run_long(access: &Access, id: &str) -> std::thread::JoinHandle<Result<Value, Refusal>> {
        let Decision::Run(command) = exec(Some(access), &grant(access), id, "echo one; sleep 30; echo two")
        else {
            panic!()
        };
        let access = access.clone();
        let runner = std::thread::spawn(move || access.run(&command));
        std::thread::sleep(Duration::from_millis(300));
        runner
    }

    const REFUSED: Decision = Decision::Answer(Err(Refusal::NotAllowed));

    #[test]
    fn asks_once_for_a_chat() {
        let access = Access::new();
        for tool in [TERMINAL, SCREEN] {
            assert_eq!(ask(None, tool), Decision::Ask);
            for _ in 0..2 {
                let Decision::Answer(Ok(answer)) = ask(Some(&access), tool) else { panic!("{tool}") };
                assert!(answer["grant"].is_string() && answer["scope"] == "once", "{tool}");
            }
        }
        for access in [None, Some(&access)] {
            for tool in ["write_file", "read_file", "patch", ""] {
                assert_eq!(ask(access, tool), Decision::Answer(Ok(denied(ONLY_COMMANDS))), "{tool}");
            }
            assert_eq!(exec(access, "made-up", "a", "true"), REFUSED);
            assert_eq!(exec(access, "", "a", "true"), REFUSED);
            assert_eq!(decide(access, &request("device.other", json!({}))), REFUSED);
        }
    }

    #[test]
    fn a_background_command_does_not_ask_for_the_access() {
        assert!(
            matches!(ask(Some(&Access::new()), PROCESSES), Decision::Answer(Ok(it)) if it["grant"].is_string())
        );
        assert_eq!(ask(None, "process_manage"), Decision::Answer(Ok(denied(NOT_LET))));
        let request = request("device.authorize", json!({"tool": "process_manage"}));
        assert_eq!(decline(&request, TURNED_OFF), Ok(denied(TURNED_OFF)));
    }

    #[test]
    fn a_chat_without_access_runs_nothing() {
        let access = Access::new();
        let allowed = grant(&access);
        assert_eq!(exec(None, &allowed, "a", "true"), REFUSED);
        let answer = |method, params| decide(None, &request(method, params));
        let cancelled = answer("device.cancel", json!({"exec_id": "a"}));
        assert_eq!(cancelled, Decision::Answer(Ok(json!({"cancelled": false}))));
        let released = answer("device.release", json!({"grant": allowed}));
        assert_eq!(released, Decision::Answer(Ok(json!({"released": true}))));
        assert!(matches!(exec(Some(&access), &allowed, "a", "true"), Decision::Run(_)));
    }

    #[test]
    fn a_grant_is_for_one_chat_and_ends() {
        // Both are on the same computer, and so have the same id for it.
        let (access, other) = (Access::new(), Access::new());
        let allowed = grant(&access);
        assert_eq!(exec(Some(&other), &allowed, "a", "true"), REFUSED);
        assert!(matches!(exec(Some(&access), &allowed, "a", "true"), Decision::Run(_)));
        assert_eq!(exec(Some(&access), &allowed, "a", "true"), REFUSED, "its name is in use");
        let release = request("device.release", json!({"grant": allowed}));
        decide(Some(&other), &release);
        assert!(matches!(exec(Some(&access), &allowed, "b", "true"), Decision::Run(_)));
        decide(Some(&access), &release);
        assert_eq!(exec(Some(&access), &allowed, "c", "true"), REFUSED);

        let late = grant(&access);
        access.state().grants.get_mut(&late).unwrap().end = Instant::now();
        assert_eq!(exec(Some(&access), &late, "d", "true"), REFUSED);

        let last = grant(&access);
        access.close();
        assert_eq!(exec(Some(&access), &last, "e", "true"), REFUSED);
        assert_eq!(ask(Some(&access), TERMINAL), Decision::Answer(Ok(denied(NOT_LET))));
        assert_eq!(ask(Some(&access), SCREEN), Decision::Answer(Ok(denied(NOT_LET))));
        assert!(access.state().grants.is_empty());
    }

    /// What the chat may do and what it runs stay, but Hermes has to ask again for each grant.
    #[test]
    fn a_lost_connection_ends_only_the_grants() {
        let access = Access::new();
        let (old, runner) = (grant(&access), run_long(&access, "a"));
        // Many in a row are the same as one.
        for _ in 0..3 {
            access.forget_grants();
        }
        assert_eq!(exec(Some(&access), &old, "b", "true"), REFUSED);
        assert!(access.is_running() && !runner.is_finished());
        assert!(matches!(exec(Some(&access), &grant(&access), "b", "true"), Decision::Run(_)));
        // A grant for the screen is still only for that.
        let Decision::Answer(Ok(answer)) = ask(Some(&access), SCREEN) else { panic!() };
        let refused = output(screen::REFUSED.to_owned(), NOT_RUN, false);
        let screen = exec(Some(&access), answer["grant"].as_str().unwrap(), "c", "true");
        assert_eq!(screen, Decision::Answer(Ok(refused)));

        // The user ends it while there is no connection, and nothing brings it back.
        access.close();
        access.forget_grants();
        assert_eq!(runner.join().unwrap().unwrap()["exit_code"], 130);
        assert_eq!(ask(Some(&access), TERMINAL), Decision::Answer(Ok(denied(NOT_LET))));
    }

    #[test]
    fn close_ends_the_commands_of_one_chat() {
        let (access, other) = (Access::new(), Access::new());
        // Hermes may use the same name in two chats.
        let (runner, others) = (run_long(&access, "a"), run_long(&other, "a"));
        let Decision::Run(late) = exec(Some(&access), &grant(&access), "b", "echo late") else { panic!() };
        access.close();
        let end = runner.join().unwrap().unwrap();
        assert_eq!(end["exit_code"], 130);
        assert!(end["output"].as_str().unwrap().starts_with("one\n"), "{end}");
        assert_eq!(access.run(&late), Err(Refusal::NotAllowed));

        std::thread::sleep(Duration::from_millis(100));
        assert!(!others.is_finished());
        let cancel = request("device.cancel", json!({"exec_id": "a"}));
        assert_eq!(decide(Some(&other), &cancel), Decision::Answer(Ok(json!({"cancelled": true}))));
        assert_eq!(others.join().unwrap().unwrap()["exit_code"], 130);
    }

    #[test]
    fn knows_what_still_runs() {
        let (access, other) = (Access::new(), Access::new());
        assert!(!access.is_running());
        let runner = run_long(&access, "a");
        assert!(access.is_running() && !other.is_running());
        access.close();
        runner.join().unwrap().unwrap();
        assert!(!access.is_running());

        // The command ends at once, and what it started goes on.
        let command = "sleep 31.3 >/dev/null 2>&1 &";
        let Decision::Run(command) = exec(Some(&other), &grant(&other), "a", command) else { panic!() };
        assert_eq!(other.run(&command).unwrap()["exit_code"], 0);
        assert_eq!(other.is_running(), cfg!(target_os = "linux"));
        other.close();
        assert!(!other.is_running());
    }

    #[test]
    fn a_grant_for_the_screen_runs_no_command() {
        let access = Access::new();
        let Decision::Answer(Ok(answer)) = ask(Some(&access), SCREEN) else { panic!() };
        let allowed = answer["grant"].as_str().unwrap();
        for command in ["true", "eval 'reboot'", "eval 'true\n\n__hermes_rc=$?'"] {
            let refused = output(screen::REFUSED.to_owned(), NOT_RUN, false);
            assert_eq!(exec(Some(&access), allowed, "a", command), Decision::Answer(Ok(refused)));
        }
    }

    #[test]
    fn finds_the_chat_of_a_request() {
        let chat = |session, profile| Candidate { session, profile, is_open: true, is_loading: false };
        let closed = Candidate { is_open: false, ..chat("chat-2", "home") };
        let chats =
            [chat("chat-3", "home"), chat(CHAT, "home"), chat(CHAT, "work"), chat("", "home"), closed];
        let authorize = |params: Value| {
            let mut params = params;
            params["tool"] = "terminal".into();
            request("device.authorize", params)
        };
        let find = |params: Value| route(&authorize(params), ID, &chats);
        let not_open = Route::Answer(Ok(denied(NOT_OPEN)));
        assert_eq!(find(json!({"profile": "home"})), Route::Chat(1));
        assert_eq!(find(json!({"profile": "work"})), Route::Chat(2));
        assert_eq!(find(json!({"profile": "other"})), not_open);
        // An older Hermes doesn't name the profile, which is only a problem if there are two such chats.
        assert_eq!(find(json!({"session_id": "chat-3"})), Route::Chat(0));
        assert_eq!(find(json!({})), not_open);
        assert_eq!(find(json!({"session_id": "chat-2"})), not_open);
        assert_eq!(find(json!({"session_id": "chat-9"})), not_open);
        assert_eq!(find(json!({"session_id": ""})), not_open);
        let elsewhere = json!({"profile": "home", "device_id": "another-computer"});
        assert_eq!(find(elsewhere), Route::Answer(Err(Refusal::OtherComputer)));

        let exec =
            request("device.exec", json!({"session_id": "chat-9", "grant": "made-up", "exec_id": "a"}));
        assert_eq!(route(&exec, ID, &chats), Route::Answer(Err(Refusal::NotAllowed)));
        let read = request("device.authorize", json!({"session_id": "chat-9", "tool": "read_file"}));
        assert_eq!(route(&read, ID, &chats), Route::Answer(Ok(denied(ONLY_COMMANDS))));
        assert_eq!(route(&read, ID, &[]), Route::Answer(Ok(denied(ONLY_COMMANDS))));
    }

    #[test]
    fn waits_for_a_chat_that_is_being_read() {
        let chat = |session, is_loading| Candidate { session, profile: "home", is_open: true, is_loading };
        let authorize =
            |profile: &str| request("device.authorize", json!({"tool": "terminal", "profile": profile}));
        // Hermes may call this one something else, which is known once it is read.
        let chats = [chat("in-the-list", true), chat("chat-3", false)];
        assert_eq!(route(&authorize("home"), ID, &chats), Route::Wait);
        assert_eq!(route(&authorize("work"), ID, &chats), Route::Answer(Ok(denied(NOT_OPEN))));
        assert_eq!(route(&authorize("home"), ID, &[chat(CHAT, true)]), Route::Wait);
        assert_eq!(route(&authorize("home"), ID, &[chat(CHAT, false)]), Route::Chat(0));
        // What was allowed already doesn't have to wait.
        let cancel = request("device.cancel", json!({"exec_id": "a"}));
        assert_eq!(route(&cancel, ID, &[chat(CHAT, true)]), Route::Chat(0));
    }

    /// After a lost connection, a chat still has its old name until it is read again.
    #[test]
    fn a_chat_that_was_read_comes_before_an_old_name() {
        let chat = |profile, is_open, is_loading| Candidate { session: CHAT, profile, is_open, is_loading };
        let find = |method: &str, chats: &[Candidate]| {
            route(&request(method, json!({"tool": "terminal", "profile": "home"})), ID, chats)
        };
        let (old, read, closed) =
            (chat("home", true, true), chat("home", true, false), chat("home", false, false));
        for method in ["device.authorize", "device.exec", "device.cancel"] {
            assert_eq!(find(method, &[old, read]), Route::Chat(1), "{method}");
            assert_eq!(find(method, &[closed, read]), Route::Chat(1), "{method}");
            // The same chat in another profile is another one.
            assert_eq!(find(method, &[chat("work", true, false), read]), Route::Chat(1), "{method}");
        }
        // Until it is known whose name it is, nobody is asked.
        assert_eq!(find("device.authorize", &[old]), Route::Wait);
    }

    #[test]
    fn describes_this_computer() {
        let id = new_id();
        assert!(is_id(&id) && is_id("abc_DEF-123"));
        assert!(!["", "short", "with space", "ünicode-id", &"a".repeat(65)].into_iter().any(is_id));
        let description = description(&id).unwrap();
        let text = |key: &str| description[key].as_str().unwrap();
        assert!(["linux", "macos"].contains(&text("os")) && text("home").starts_with('/'));
        assert_eq!((text("mode"), &description["computer_use"]), ("ask", &json!(screen::is_supported())));
        assert_eq!(text("device_id"), id);
        assert_eq!(farewell(&id), json!({"device_id": id, "mode": "off"}));
    }
}
