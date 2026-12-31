//! What Hermes asks the user, as its gateway sends it, and what an answer to an approval has.

use super::{connection::Connection, list, one_line, string};
use crate::{
    device,
    effect::{self, Fact},
    ids::RequestId,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Something that Hermes waits for the user to decide.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub id: RequestId,
    pub generation: u64,
    pub kind: PromptKind,
    pub choices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PromptKind {
    Approval {
        command: String,
        description: String,
        /// What it does, as far as Hermes says so.
        facts: Vec<Fact>,
        /// What it changes in a file. Only Hermes 1.1.2 says so, and `command` is a short form of it then.
        change: Option<FileChange>,
    },
    /// Hermes wants to save new routines, or to change one. It calls them jobs.
    Schedule {
        text: String,
        is_edit: bool,
        /// Those that the user can choose from, in the order of their numbers, which is none if there is only
        /// one. Missing if a part of them can't be read, since nobody can agree to that.
        jobs: Option<Vec<Job>>,
    },
    Question {
        text: String,
        is_multiple: bool,
    },
    Secret(Secret),
    /// Hermes wants to run a command on the user's computer.
    Command {
        text: String,
        summary: String,
        /// It is to see the screen, and to use the mouse and the keyboard.
        is_screen: bool,
    },
    /// Hermes wants to connect apps, or to install something.
    Connection(Box<Connection>),
}

/// What Hermes wants to change in a file, or in several.
#[derive(Clone, Debug, PartialEq)]
pub struct FileChange {
    /// The full path, or all of them with commas between them.
    pub path: String,
    /// The changed lines, each with its sign, and without the names of the files above them.
    pub diff: String,
    /// Hermes left out the middle, since it was too long.
    pub is_partial: bool,
}

impl FileChange {
    fn parse(value: &Value) -> Option<Self> {
        let text = |key| Some(string(value, key).to_owned()).filter(|text| !text.trim().is_empty());
        // If it isn't clear that all is there, the card doesn't look as if it were.
        let is_partial = !matches!(value["partial"], Value::Null | Value::Bool(false));
        Some(Self { path: text("path")?, diff: text("diff")?, is_partial })
    }
}

/// One of several routines that Hermes wants to save.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    /// What Hermes calls it in the answer.
    pub index: u64,
    pub label: String,
}

impl Job {
    fn parse(value: &Value) -> Option<Self> {
        let labels = ["name", "summary"].map(|key| one_line(string(value, key)));
        let label = labels.into_iter().find(|label| !label.is_empty())?;
        Some(Self { index: value["index"].as_u64()?, label })
    }

    fn parse_all(value: &Value) -> Option<Vec<Self>> {
        if value.is_null() {
            return Some(Vec::new());
        }
        let mut jobs = value.as_array()?.iter().map(Self::parse).collect::<Option<Vec<_>>>()?;
        jobs.sort_by_key(|job| job.index);
        let is_clear = !jobs.is_empty() && jobs.is_sorted_by(|one, next| one.index < next.index);
        is_clear.then_some(jobs)
    }
}

/// What the user types for Hermes and not for its model.
#[derive(Clone, Debug, PartialEq)]
pub enum Secret {
    /// The password for a command that runs as the administrator.
    Sudo { command: String },
    /// A value that Hermes keeps under a name.
    Variable { name: String, text: String },
    /// The master password of a password manager.
    Unlock { vault: String },
    /// A code that a site has just sent.
    Code { site: String, hint: String },
    /// A login for a site.
    Login { site: String, origin: String },
}

impl Prompt {
    pub fn is_command(&self) -> bool {
        matches!(self.kind, PromptKind::Command { .. })
    }

    pub fn connection(&self) -> Option<&Connection> {
        match &self.kind {
            PromptKind::Connection(connection) => Some(connection),
            _ => None,
        }
    }

    /// Whether Hermes waits for the user. It can also work on what the user agreed to.
    pub fn needs_user(&self) -> bool {
        self.connection().is_none_or(Connection::needs_user)
    }

    /// Reads what Hermes wants to connect. It is the same after the event as in the state of the chat.
    pub(super) fn parse_connection(value: &Value) -> Option<Self> {
        let (id, connection) = Connection::parse(value)?;
        let kind = PromptKind::Connection(Box::new(connection));
        Some(Self { id, generation: 0, kind, choices: Vec::new() })
    }

    /// Reads a request of the gateway, unless it is one that this app leaves to others.
    pub(super) fn parse_request(request: &Value) -> Option<Self> {
        let text = |key| string(&request["params"], key).to_owned();
        let secret = match string(request, "method") {
            "device.authorize" => {
                let is_screen = string(&request["params"], "tool") == device::SCREEN;
                let (text, summary) = (text("detail"), text("summary"));
                let kind = PromptKind::Command { text, summary, is_screen };
                return Self::of_request(request, kind);
            }
            "sudo" => Secret::Sudo { command: text("command") },
            "secret" => Secret::Variable { name: text("env_var"), text: text("prompt") },
            "vault.unlock_prompt" => Secret::Unlock { vault: text("display_name") },
            "vault.code" => Secret::Code { site: text("site"), hint: text("hint") },
            "vault.save_login" => Secret::Login { site: text("site"), origin: text("origin") },
            _ => return None,
        };
        Self::of_request(request, PromptKind::Secret(secret))
    }

    fn of_request(request: &Value, kind: PromptKind) -> Option<Self> {
        let id = RequestId::new(request["id"].as_str()?);
        Some(Self { id, generation: 0, kind, choices: Vec::new() })
    }

    /// What to send for a choice of an approval, or nothing if the user can't choose it now. `unticked` has the
    /// routines that the user doesn't want, each with the id of its prompt.
    pub fn approval(&self, choice: &str, unticked: &BTreeSet<(RequestId, u64)>) -> Option<Value> {
        let answer = json!({"choice": choice});
        let PromptKind::Schedule { text, jobs, .. } = &self.kind else { return Some(answer) };
        if choice == "deny" {
            return Some(answer);
        }
        // Nobody can agree to what isn't shown.
        let jobs = jobs.as_ref().filter(|_| !text.trim().is_empty())?;
        if jobs.is_empty() {
            // Hermes refuses a list that it didn't ask for.
            return Some(answer);
        }
        let ticked = jobs.iter().map(|job| job.index);
        let ticked: Vec<_> = ticked.filter(|index| !unticked.contains(&(self.id.clone(), *index))).collect();
        (!ticked.is_empty()).then(|| json!({"choice": choice, "include": ticked}))
    }

    pub(super) fn parse(value: &Value) -> Option<Self> {
        let approval_kind = string(value, "approval_kind");
        let kind = match string(value, "kind") {
            "approval" if matches!(approval_kind, "schedule" | "schedule_edit") => PromptKind::Schedule {
                text: string(value, "description").to_owned(),
                is_edit: approval_kind == "schedule_edit",
                jobs: Job::parse_all(&value["jobs"]),
            },
            "approval" => PromptKind::Approval {
                command: string(value, "command").to_owned(),
                description: string(value, "description").to_owned(),
                facts: effect::facts(value),
                change: FileChange::parse(&value["file_diff"]),
            },
            "clarify" => PromptKind::Question {
                text: string(value, "question").to_owned(),
                is_multiple: value["multi_select"].as_bool().unwrap_or(false),
            },
            _ => return None,
        };
        Some(Self {
            id: RequestId::new(value["prompt_id"].as_str()?),
            generation: value["execution_generation"].as_u64()?,
            kind,
            choices: list(&value["choices"]).filter_map(|it| Some(it.as_str()?.to_owned())).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{
        Change, Event, REQUEST, Transcript,
        tests::{event, working},
    };

    fn approval(extra: Value) -> Prompt {
        let mut value = json!({"kind": "approval", "prompt_id": "p", "execution_generation": 7,
            "command": "rm x", "description": "Why: tea", "choices": ["once", "session", "always", "deny"]});
        value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        Prompt::parse(&value).unwrap()
    }

    fn schedule(jobs: Value) -> Prompt {
        approval(json!({"approval_kind": "schedule", "jobs": jobs}))
    }

    fn two_jobs() -> Value {
        json!([{"index": 2, "name": " ", "summary": "Tea\nat five"}, {"index": 1, "name": "News", "summary": "Daily"}])
    }

    #[test]
    fn reads_what_an_approval_is_for() {
        let command = PromptKind::Approval {
            command: "rm x".into(),
            description: "Why: tea".into(),
            facts: Vec::new(),
            change: None,
        };
        for extra in
            [json!({}), json!({"approval_kind": "network"}), json!({"approval_kind": "new", "jobs": []})]
        {
            assert_eq!(approval(extra).kind, command);
        }
        let kind = |is_edit, jobs| PromptKind::Schedule { text: "Why: tea".into(), is_edit, jobs };
        assert_eq!(approval(json!({"approval_kind": "schedule"})).kind, kind(false, Some(vec![])));
        assert_eq!(approval(json!({"approval_kind": "schedule_edit"})).kind, kind(true, Some(vec![])));
        let job = |index, label: &str| Job { index, label: label.into() };
        let jobs = vec![job(1, "News"), job(2, "Tea at five")];
        assert_eq!(schedule(two_jobs()).kind, kind(false, Some(jobs)));
        let good = json!({"index": 1, "name": "News"});
        let broken = [
            json!([]),
            json!("News"),
            json!([good, {"name": "Tea"}]),
            json!([good, {"index": "2", "name": "Tea"}]),
            json!([good, {"index": 2.5, "name": "Tea"}]),
            json!([good, {"index": -2, "name": "Tea"}]),
            json!([good, {"index": 2}]),
            json!([good, good]),
            json!([good, null]),
        ];
        for jobs in broken {
            assert_eq!(schedule(jobs.clone()).kind, kind(false, None), "{jobs}");
        }
    }

    #[test]
    fn reads_what_changes_in_a_file() {
        let change = |file_diff: Value| match approval(json!({"file_diff": file_diff})).kind {
            PromptKind::Approval { command, change, .. } => {
                assert_eq!(command, "rm x");
                change
            }
            other => panic!("{other:?}"),
        };
        let (path, diff) = ("/srv/app/AGENTS.md", "@@ -1 +1 @@\n-tea\n+té\n");
        let whole = FileChange { path: path.into(), diff: diff.into(), is_partial: false };
        let partial = FileChange { is_partial: true, ..whole.clone() };
        for (value, expected) in [
            (json!({"path": path, "diff": diff}), Some(&whole)),
            (json!({"path": path, "diff": diff, "partial": null}), Some(&whole)),
            (json!({"path": path, "diff": diff, "partial": false}), Some(&whole)),
            (json!({"path": path, "diff": diff, "partial": true}), Some(&partial)),
            (json!({"path": path, "diff": diff, "partial": "yes"}), Some(&partial)),
            (Value::Null, None),
            (json!(diff), None),
            (json!([path, diff]), None),
            (json!({}), None),
            (json!({"path": path}), None),
            (json!({"diff": diff}), None),
            (json!({"path": " \n", "diff": diff}), None),
            (json!({"path": path, "diff": ""}), None),
            (json!({"path": path, "diff": " \n"}), None),
            (json!({"path": [path], "diff": diff}), None),
            (json!({"path": path, "diff": 1}), None),
        ] {
            assert_eq!(change(value.clone()).as_ref(), expected, "{value}");
        }
    }

    #[test]
    fn an_approval_names_routines_only_if_hermes_listed_them() {
        let unticked = |jobs: &[(&str, u64)]| {
            jobs.iter().map(|(id, index)| (RequestId::new(id.to_string()), *index)).collect()
        };
        let (none, all) = (unticked(&[]), unticked(&[("p", 1), ("p", 2)]));
        let edit = approval(json!({"approval_kind": "schedule_edit", "choices": ["once", "deny"]}));
        for prompt in [approval(json!({})), edit, schedule(Value::Null)] {
            for choice in ["once", "session", "always", "deny"] {
                assert_eq!(prompt.approval(choice, &all), Some(json!({"choice": choice})));
            }
        }
        let (several, broken) = (schedule(two_jobs()), schedule(json!([{"name": "Tea"}])));
        for choice in ["once", "session", "always"] {
            let include = |jobs: Value| Some(json!({"choice": choice, "include": jobs}));
            assert_eq!(several.approval(choice, &none), include(json!([1, 2])));
            assert_eq!(several.approval(choice, &unticked(&[("p", 1)])), include(json!([2])));
            // What was unticked for another prompt, or isn't there, changes nothing.
            assert_eq!(several.approval(choice, &unticked(&[("q", 1), ("p", 3)])), include(json!([1, 2])));
            assert_eq!(several.approval(choice, &all), None);
            assert_eq!(broken.approval(choice, &none), None);
        }
        for prompt in [several, broken] {
            assert_eq!(prompt.approval("deny", &none), Some(json!({"choice": "deny"})));
            assert_eq!(prompt.approval("deny", &all), Some(json!({"choice": "deny"})));
        }
        // Without a text, nobody knows what it is.
        for extra in [json!({}), json!({"jobs": two_jobs()}), json!({"approval_kind": "schedule_edit"})] {
            let mut value = json!({"approval_kind": "schedule", "description": " \n"});
            value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let prompt = approval(value);
            assert_eq!(prompt.approval("once", &none), None);
            assert_eq!(prompt.approval("deny", &none), Some(json!({"choice": "deny"})));
        }
    }

    #[test]
    fn unticked_routines_stay_when_the_prompt_comes_again() {
        let ask = |id: &str| {
            json!({"kind": "approval", "approval_kind": "schedule", "prompt_id": id, "execution_generation": 7,
                "description": "Schedule these 2 jobs", "choices": ["once", "deny"], "jobs": two_jobs()})
        };
        let unticked = BTreeSet::from([("p".into(), 1)]);
        let included =
            |chat: &Transcript| chat.prompts[0].approval("once", &unticked).unwrap()["include"].clone();
        let mut chat = working();
        for _ in 0..2 {
            chat.apply(&event("approval.request", ask("p")));
            assert_eq!((chat.prompts.len(), included(&chat)), (1, json!([2])));
        }
        chat.join(&json!({"running": true, "prompts": [ask("p")]}), &[], None);
        assert_eq!((chat.prompts.len(), included(&chat)), (1, json!([2])));
        chat.apply(&event("approval.settled", json!({"prompt_id": "p"})));
        chat.apply(&event("approval.request", ask("q")));
        assert_eq!(included(&chat), json!([1, 2]));
    }

    #[test]
    fn asks_for_secrets() {
        let request = |id: &str, method: &str, params: Value| Event {
            kind: REQUEST.into(),
            payload: json!({"id": id, "method": method, "params": params}),
            ..Event::default()
        };
        let mut chat = working();
        let sudo = request("srq-1", "sudo", json!({"command": "pacman -Syu"}));
        chat.apply(&sudo);
        chat.apply(&sudo);
        chat.apply(&request("srq-2", "vault.save_login", json!({"site": "example.com"})));
        // Another app may know what to do with this one.
        chat.apply(&request("srq-3", "device.exec", json!({})));
        let kinds: Vec<_> = chat.prompts.iter().map(|it| it.kind.clone()).collect();
        assert_eq!(
            kinds,
            [
                PromptKind::Secret(Secret::Sudo { command: "pacman -Syu".into() }),
                PromptKind::Secret(Secret::Login { site: "example.com".into(), origin: String::new() }),
            ]
        );
        let cancel = |id: &str, reason: &str| event("request.cancel", json!({"id": id, "reason": reason}));
        assert_eq!(chat.apply(&cancel("srq-1", "resolved")), []);
        assert_eq!(chat.apply(&cancel("srq-2", "timeout")), [Change::Added]);
        // It was answered here already.
        assert_eq!(chat.apply(&cancel("srq-2", "timeout")), []);
        assert!(chat.prompts.is_empty());
        let open =
            json!([{"id": "srq-4", "method": "secret", "params": {"env_var": "KEY", "prompt": "The key"}}]);
        chat.join(&json!({"running": true, "open_requests": open}), &[], None);
        assert_eq!(chat.prompts[0].id, "srq-4".into());
    }
}
