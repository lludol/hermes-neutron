//! Commands that Hermes runs on this computer, for one chat that the user allows it to.
//!
//! A chat with this access has a connection of its own, which tells Hermes about the computer. So the other
//! chats don't know of it. This file decides what runs: only what comes with a grant, and only an answer of
//! the user makes one.

use crate::shell;
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// How long commands may start that belong to what the user allowed. A command itself may take longer.
const GRANT_TIME: Duration = Duration::from_secs(120);

const DEFAULT_TIMEOUT: u64 = 180;
const MAX_TIMEOUT: u64 = 24 * 60 * 60;

/// Hermes' tools that may ask. The others work with files, and Hermes can do that with commands too, which
/// the user can read.
const TOOLS: [&str; 2] = ["terminal", "process_manage"];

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

/// This computer, as one chat may use it. It ends with `close`.
#[derive(Clone)]
pub struct Computer {
    /// A new one each time, so that to close one says nothing about the access of another chat.
    id: String,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    /// What the user allowed, and until when.
    grants: HashMap<String, Instant>,
    /// The commands that run, by Hermes' names for them.
    running: HashMap<String, Arc<shell::Running>>,
    is_closed: bool,
}

/// Whether commands can run here at all.
pub fn is_supported() -> bool {
    shell::path().is_some()
}

/// Ends all commands of all chats.
pub fn end_all() {
    shell::end_all();
}

impl Computer {
    pub fn new() -> Self {
        Self { id: uuid::Uuid::new_v4().to_string(), state: Arc::default() }
    }

    /// What Hermes gets to know, so that its commands fit.
    pub fn description(&self) -> Result<Value> {
        let shell = shell::path().context("There is no bash on this computer.")?;
        let home = env::home_dir().context("There is no home folder.")?;
        let home = home.to_string_lossy();
        let os = if cfg!(target_os = "macos") { "macos" } else { "linux" };
        Ok(json!({
            "device_id": self.id,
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
            "computer_use": false,
            "app_version": env!("CARGO_PKG_VERSION"),
        }))
    }

    /// Tells Hermes that the access is over.
    pub fn farewell(&self) -> Value {
        json!({"device_id": self.id, "mode": "off"})
    }

    /// Decides about a request that came for `session`, the only chat that may use this.
    pub fn decide(&self, request: &Value, session: &str) -> Decision {
        let params = &request["params"];
        let text = |key: &str| params[key].as_str().unwrap_or_default();
        let refuse = |refusal| Decision::Answer(Err(refusal));
        if text("device_id") != self.id {
            return refuse(Refusal::OtherComputer);
        }
        if session.is_empty() || text("session_id") != session || self.state().is_closed {
            return refuse(Refusal::NotAllowed);
        }
        match request["method"].as_str().unwrap_or_default() {
            "device.authorize" if TOOLS.contains(&text("tool")) => Decision::Ask,
            "device.authorize" => Decision::Answer(Ok(json!({
                "denied": true,
                "reason": "this app only allows commands, so use the terminal tool with device=\"user\"",
            }))),
            "device.exec" => {
                let mut state = self.state();
                state.grants.retain(|_, end| *end > Instant::now());
                let id = text("exec_id");
                let is_allowed = state.grants.contains_key(text("grant"));
                if !is_allowed || id.is_empty() || state.running.contains_key(id) {
                    return refuse(Refusal::NotAllowed);
                }
                let timeout = params["timeout_s"].as_u64().unwrap_or(DEFAULT_TIMEOUT).clamp(1, MAX_TIMEOUT);
                state.running.insert(id.to_owned(), Arc::default());
                Decision::Run(Command {
                    id: id.to_owned(),
                    script: shell::Script {
                        text: text("command").to_owned(),
                        folder: params["cwd"].as_str().map(str::to_owned),
                        input: text("stdin").to_owned(),
                        is_login: params["login"].as_bool().unwrap_or(false),
                        timeout: Duration::from_secs(timeout),
                    },
                })
            }
            "device.cancel" => {
                let running = self.state().running.get(text("exec_id")).cloned();
                running.iter().for_each(|it| it.cancel());
                Decision::Answer(Ok(json!({"cancelled": running.is_some()})))
            }
            "device.release" => {
                self.state().grants.remove(text("grant"));
                Decision::Answer(Ok(json!({"released": true})))
            }
            _ => refuse(Refusal::NotAllowed),
        }
    }

    /// The answer to what the user was asked.
    pub fn answer(&self, is_allowed: bool) -> Value {
        let mut state = self.state();
        if !is_allowed || state.is_closed {
            return json!({"denied": true});
        }
        let grant = uuid::Uuid::new_v4().to_string();
        state.grants.insert(grant.clone(), Instant::now() + GRANT_TIME);
        json!({"grant": grant, "scope": "once", "expires_in_s": GRANT_TIME.as_secs()})
    }

    /// Runs a command that `decide` let through, and waits for its end.
    pub fn run(&self, command: &Command) -> Result<Value, Refusal> {
        let Some(running) = self.state().running.get(&command.id).cloned() else {
            return Err(Refusal::NotAllowed);
        };
        let result = shell::run(&command.script, &running, &self.id);
        self.state().running.remove(&command.id);
        let end = result.map_err(|_| Refusal::Failed)?;
        Ok(json!({"output": end.output, "exit_code": end.code, "truncated": end.is_cut}))
    }

    /// Takes everything back, and ends what still runs.
    pub fn close(&self) {
        let mut state = self.state();
        state.is_closed = true;
        state.grants.clear();
        let running: Vec<_> = state.running.drain().map(|(_, running)| running).collect();
        drop(state);
        running.iter().for_each(|it| it.cancel());
        shell::end_of(&self.id);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const CHAT: &str = "chat-1";

    fn request(computer: &Computer, method: &str, more: Value) -> Value {
        let mut params = json!({"device_id": computer.id, "session_id": CHAT});
        params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        json!({"id": "srq-1", "method": method, "params": params})
    }

    fn grant(computer: &Computer) -> String {
        computer.answer(true)["grant"].as_str().unwrap().to_owned()
    }

    fn exec(computer: &Computer, grant: &str, id: &str, command: &str) -> Decision {
        let params = json!({"grant": grant, "exec_id": id, "command": command});
        computer.decide(&request(computer, "device.exec", params), CHAT)
    }

    const REFUSED: Decision = Decision::Answer(Err(Refusal::NotAllowed));

    #[test]
    fn only_the_user_allows_commands() {
        let computer = Computer::new();
        let ask = |tool: &str| {
            computer.decide(&request(&computer, "device.authorize", json!({"tool": tool})), CHAT)
        };
        assert_eq!(ask("terminal"), Decision::Ask);
        for tool in ["write_file", "read_file", "patch", "computer_use", ""] {
            let Decision::Answer(Ok(answer)) = ask(tool) else { panic!("{tool}") };
            assert_eq!((&answer["denied"], &answer["grant"]), (&json!(true), &Value::Null), "{tool}");
        }
        assert_eq!(exec(&computer, "made-up", "a", "true"), REFUSED);
        assert_eq!(exec(&computer, "", "a", "true"), REFUSED);
        assert_eq!(computer.answer(false), json!({"denied": true}));
        assert_eq!(computer.decide(&request(&computer, "device.other", json!({})), CHAT), REFUSED);
    }

    #[test]
    fn a_grant_is_for_one_chat_and_ends() {
        let (computer, other) = (Computer::new(), Computer::new());
        let allowed = grant(&computer);
        let params = json!({"grant": allowed, "exec_id": "a", "command": "true"});
        let request = request(&computer, "device.exec", params);
        assert_eq!(computer.decide(&request, "chat-2"), REFUSED);
        assert_eq!(computer.decide(&request, ""), REFUSED);
        assert_eq!(other.decide(&request, CHAT), Decision::Answer(Err(Refusal::OtherComputer)));
        assert_eq!(exec(&other, &allowed, "a", "true"), REFUSED);

        assert!(matches!(exec(&computer, &allowed, "a", "true"), Decision::Run(_)));
        assert_eq!(exec(&computer, &allowed, "a", "true"), REFUSED, "its name is in use");
        computer.decide(&self::request(&computer, "device.release", json!({"grant": allowed})), CHAT);
        assert_eq!(exec(&computer, &allowed, "b", "true"), REFUSED);

        let late = grant(&computer);
        *computer.state().grants.get_mut(&late).unwrap() = Instant::now();
        assert_eq!(exec(&computer, &late, "c", "true"), REFUSED);

        let last = grant(&computer);
        computer.close();
        assert_eq!(exec(&computer, &last, "d", "true"), REFUSED);
        assert_eq!(computer.answer(true), json!({"denied": true}));
    }

    #[test]
    fn close_ends_commands() {
        let computer = Computer::new();
        let allowed = grant(&computer);
        let Decision::Run(command) = exec(&computer, &allowed, "a", "echo one; sleep 30; echo two") else {
            panic!()
        };
        let Decision::Run(late) = exec(&computer, &allowed, "b", "echo late") else { panic!() };
        let runner = std::thread::spawn({
            let (computer, command) = (computer.clone(), command.clone());
            move || computer.run(&command)
        });
        std::thread::sleep(Duration::from_millis(300));
        computer.close();
        let end = runner.join().unwrap().unwrap();
        assert_eq!(end["exit_code"], 130);
        assert!(end["output"].as_str().unwrap().starts_with("one\n"), "{end}");
        assert_eq!(computer.run(&late), Err(Refusal::NotAllowed));
    }

    #[test]
    fn describes_this_computer() {
        let description = Computer::new().description().unwrap();
        let text = |key: &str| description[key].as_str().unwrap();
        assert!(["linux", "macos"].contains(&text("os")) && text("home").starts_with('/'));
        assert_eq!((text("mode"), &description["computer_use"]), ("ask", &json!(false)));
    }
}
