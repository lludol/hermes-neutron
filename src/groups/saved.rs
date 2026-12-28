//! The machines that a Hermes has saved. Over these it reaches the agents of other machines by itself, also without a
//! public address of theirs: it signs in there, asks for the permission, and renews it.
//!
//! What it calls such a machine means something only to itself. So a machine is known by its installation alone, and
//! never by a name, an address or an id. Where one is and with which login stays out of the app: `listed` drops it.

use super::{agents::link_problem, setup::Calls};
use crate::{
    ids::{ConnectionId, ProfileId},
    usage::document,
};
use anyhow::{Result, anyhow};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// How many machines Hermes takes in one question, and how many profiles for each.
const MOST: usize = 32;

/// How many seconds Hermes gives the program with the list.
const PATIENCE: u64 = 45;

/// What each Hermes says about its saved machines, by its installation. One that isn't there wasn't asked yet.
pub type Reaches = HashMap<String, Reach>;

#[derive(Clone, Debug, PartialEq)]
pub enum Reach {
    Asking,
    /// Hermes didn't say it.
    Failed,
    Known(Saved),
}

/// The saved machines of a Hermes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saved {
    rows: Vec<Row>,
    /// There are some of Hermes Cloud. They aren't asked, since that would wake them.
    has_cloud: bool,
}

/// What one question found out about a machine.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    connection: ConnectionId,
    /// It is missing if the machine lends none of the profiles that it was asked for.
    installation: Option<String>,
    /// What names the abilities of each profile that can be asked.
    digests: HashMap<ProfileId, String>,
    /// Why the first of the others can't be.
    reason: Option<String>,
}

impl Row {
    fn parse(connection: &ConnectionId, answer: &Value) -> Self {
        let digest = |(profile, catalog): (&String, &Value)| {
            let digest = catalog["catalog_digest"].as_str().filter(|digest| !digest.is_empty())?;
            Some((ProfileId::new(profile.clone()), digest.to_owned()))
        };
        let text = |name: &str| answer[name].as_str().filter(|it| !it.is_empty()).map(str::to_owned);
        Self {
            connection: connection.clone(),
            installation: text("installation_id"),
            // `ready` is about all profiles together, so it says nothing about a single one.
            digests: answer["catalogs"].as_object().into_iter().flatten().filter_map(digest).collect(),
            reason: text("reason"),
        }
    }
}

impl Saved {
    /// The machine over which an agent can be asked, and what names its abilities.
    pub fn way(&self, installation: &str, profile: &ProfileId) -> Option<(ConnectionId, String)> {
        let mut rows = self.rows.iter().filter(|row| row.installation.as_deref() == Some(installation));
        rows.find_map(|row| Some((row.connection.clone(), row.digests.get(profile)?.clone())))
    }

    /// Why there is no way to an agent, and what helps. `home` is the name of the machine that has the list.
    pub fn problem(&self, installation: &str, home: &str) -> String {
        let is_found = |row: &&Row| row.installation.as_deref() == Some(installation);
        if self.rows.iter().any(|row| is_found(&row)) {
            return format!("Hermes on {home} can't ask this agent now. Try again later");
        }
        // One that can't be reached doesn't say which one it is. One that only refuses is another one, since the app
        // knows from the machine of the agent that it wouldn't.
        let reasons: Vec<_> = self.rows.iter().filter(|row| row.installation.is_none()).collect();
        let is_silent =
            |is_it: fn(&str) -> bool| reasons.iter().any(|row| row.reason.as_deref().is_some_and(is_it));
        if is_silent(needs_sign_in) {
            return format!("Maybe its sign-in ended. Sign in again in Hermes on {home}");
        }
        if is_silent(|reason| is_away(reason) || reason.starts_with("ssh_")) {
            return format!("Hermes on {home} can't reach it now. Is it saved there?");
        }
        match self.has_cloud {
            true => {
                format!("Hermes on {home} doesn't have its machine saved, or only as one of Hermes Cloud")
            }
            false => format!("Its machine isn't saved in Hermes on {home}. Save it there"),
        }
    }
}

/// Reads the ids of the machines that can be asked, and whether there are others. Nothing else of the list is kept: it
/// has their addresses and logins.
fn listed(answer: &Value) -> Option<(Vec<ConnectionId>, bool)> {
    let output = answer["output"].as_str().filter(|_| answer["code"] == 0)?;
    let list = document(output, |it| it["machines"].is_array())?;
    let machines = list["machines"].as_array()?;
    let is_asked = |machine: &&Value| machine["kind"] != "local" && machine["kind"] != "cloud";
    let ids = machines.iter().filter(is_asked).filter_map(|it| it["id"].as_str().filter(|id| !id.is_empty()));
    Some((
        ids.map(|id| ConnectionId::new(id.to_owned())).collect(),
        machines.iter().any(|it| it["kind"] == "cloud"),
    ))
}

/// Asks the Hermes of a machine which of its saved machines lend these `others`. That can take minutes. `profile` is one of
/// its own.
pub async fn ask<C: Calls>(home: &C, profile: &ProfileId, others: &[ProfileId]) -> Result<Saved> {
    let question = json!({"argv": ["machines", "list", "--json"], "timeout": PATIENCE});
    // Neither the answer nor an error may get into a log.
    let listed = listed(&home.call("cli.exec", question).await?);
    let (ids, has_cloud) = listed.ok_or_else(|| anyhow!("Hermes didn't list its saved machines."))?;
    let mut rows = Vec::new();
    for ids in ids.chunks(MOST) {
        for others in others.chunks(MOST) {
            // It isn't known which id is which machine, so each is asked for all of them.
            let profiles: Map<_, _> = ids.iter().map(|id| (id.to_string(), json!(others))).collect();
            let params = json!({"profile": profile, "connection_ids": ids, "profiles": profiles});
            let answer = home.call("groups.peer.reachable", params).await?;
            rows.extend(ids.iter().map(|id| Row::parse(id, &answer[&**id])));
        }
    }
    Ok(Saved { rows, has_cloud })
}

fn needs_sign_in(reason: &str) -> bool {
    matches!(reason, "sign_in_required" | "ssh_auth_failed" | "ssh_host_key_changed" | "ssh_interactive_auth")
}

/// Whether the machine just doesn't answer, so that waiting helps.
pub fn is_away(reason: &str) -> bool {
    matches!(reason, "" | "unreachable" | "asleep" | "peer_unreachable" | "reseat_backoff")
}

/// Why the Hermes on `home` can't ask an agent over a saved machine, and what helps, in plain words.
pub fn problem(reason: &str, home: &str) -> String {
    match reason {
        _ if needs_sign_in(reason) => format!("Sign in to its machine again in Hermes on {home}"),
        _ if is_away(reason) => format!("Hermes on {home} can't reach its machine now"),
        "machine_removed" | "local_connection" => {
            format!("Its machine isn't saved in Hermes on {home} any more. Save it there")
        }
        "member_update_required" => "Its Hermes is too old. Update it there".into(),
        "peer_target_mismatch" => format!("What is saved in Hermes on {home} leads to another machine now"),
        "peer_target_unsupported" | "ssh_unsupported_platform" => {
            format!("Its Hermes and the one on {home} don't fit together. Update both")
        }
        "profile_unknown" | "profile_mismatch" => "Its Hermes doesn't run this profile".into(),
        "access_revoked" => "The permission to ask it was taken back on its machine".into(),
        "access_lapsed" | "access_unverified" | "invalid_room_grant" | "room_reauthorization_required" => {
            "The permission to ask it ran out".into()
        }
        "permission_denied" => "The login may not do that".into(),
        "runtime_draining" | "runtime_coordination_required" | "storage_unavailable" => {
            "Hermes isn't ready. Try again later".into()
        }
        _ => link_problem(reason).into(),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use futures::executor::block_on;
    use std::cell::RefCell;

    pub fn saved(rows: &[(&str, Value)], has_cloud: bool) -> Saved {
        Saved { rows: rows.iter().map(|(id, row)| Row::parse(&(*id).into(), row)).collect(), has_cloud }
    }

    /// A Hermes with these machines in its list. Each lends its profile `default` only.
    struct Fake {
        output: String,
        code: i64,
        asked: RefCell<Vec<(usize, usize)>>,
    }

    impl Calls for Fake {
        async fn call(&self, method: &str, params: Value) -> Result<Value> {
            if method == "cli.exec" {
                assert_eq!(params["argv"], json!(["machines", "list", "--json"]));
                return Ok(json!({"blocked": false, "code": self.code, "output": self.output}));
            }
            assert_eq!((method, &params["profile"]), ("groups.peer.reachable", &json!("work")));
            let names: Vec<_> = params.as_object().unwrap().keys().map(String::as_str).collect();
            assert_eq!(names, ["profile", "connection_ids", "profiles"]);
            let ids = params["connection_ids"].as_array().unwrap();
            let mut count = 0;
            let answer = ids.iter().map(|id| {
                let id = id.as_str().unwrap();
                let profiles = params["profiles"][id].as_array().unwrap();
                count = profiles.len();
                let has_default = profiles.contains(&json!("default"));
                let catalogs =
                    if has_default { json!({"default": {"catalog_digest": "d"}}) } else { json!({}) };
                let installation = has_default.then(|| format!("install:{id}"));
                let reason = (profiles.len() > 1).then_some("profile_mismatch");
                let row = json!({"ready": reason.is_none(), "reason": reason, "installation_id": installation,
                    "catalogs": catalogs});
                (id.to_owned(), row)
            });
            let answer: Map<_, _> = answer.collect();
            self.asked.borrow_mut().push((ids.len(), count));
            Ok(answer.into())
        }
    }

    fn fake(machines: Value) -> Fake {
        let output = format!("{}\nWARNING {{x}}", json!({"primary": "local", "machines": machines}));
        Fake { output, code: 0, asked: RefCell::default() }
    }

    fn ask(fake: &Fake, others: &[&str]) -> Result<Saved> {
        let others: Vec<_> = others.iter().map(|it| ProfileId::from(*it)).collect();
        block_on(super::ask(fake, &"work".into(), &others))
    }

    #[test]
    fn finds_the_saved_machine_of_an_agent() {
        let machine = |id: &str, kind: &str| json!({"id": id, "label": "Box", "kind": kind, "target": "ssh://me@box.example"});
        let fake = fake(json!([
            machine("local", "local"),
            machine("nas", "ssh"),
            machine("web", "url"),
            machine("c", "cloud")
        ]));
        let saved = ask(&fake, &["default", "backup"]).unwrap();
        assert_eq!(*fake.asked.borrow(), [(2, 2)], "neither this machine nor one that sleeps");
        assert_eq!(saved.way("install:nas", &"default".into()), Some(("nas".into(), "d".into())));
        assert_eq!(saved.way("install:web", &"default".into()), Some(("web".into(), "d".into())));
        // The other profile fails, and nothing but the installation names a machine.
        assert_eq!(saved.way("install:nas", &"backup".into()), None);
        for other in ["nas", "Box", "", "install:c"] {
            assert_eq!(saved.way(other, &"default".into()), None, "{other}");
        }
        assert!(saved.problem("install:c", "Home").contains("Hermes Cloud"));
        // Where they are and with which login isn't kept.
        let kept = format!("{saved:?}");
        assert!(!kept.contains("example") && !kept.contains("Box"), "{kept}");
    }

    #[test]
    fn asks_no_more_at_once_than_hermes_takes() {
        assert!(ask(&fake(json!([])), &["default"]).unwrap().rows.is_empty());
        let empty = fake(json!([{"id": "local", "kind": "local"}]));
        ask(&empty, &["default"]).unwrap();
        assert!(empty.asked.borrow().is_empty(), "Hermes refuses an empty list");

        let many = (0..40).map(|index| json!({"id": format!("m{index}"), "kind": "ssh"})).collect::<Vec<_>>();
        let many = fake(many.into());
        let names: Vec<_> = (0..33).map(|index| format!("p{index}")).chain(["default".into()]).collect();
        let saved = ask(&many, &names.iter().map(String::as_str).collect::<Vec<_>>()).unwrap();
        assert_eq!(*many.asked.borrow(), [(32, 32), (32, 2), (8, 32), (8, 2)]);
        assert!(saved.way("install:m39", &"default".into()).is_some());
    }

    #[test]
    fn a_failed_list_is_not_an_empty_one() {
        let failed = Fake { code: 1, ..fake(json!([])) };
        assert!(ask(&failed, &["default"]).is_err());
        let garbled = Fake {
            output: "{\"machines\": [{\"target\": \"ssh://me@box.example\"".into(),
            ..fake(json!([]))
        };
        let error = format!("{:?}", ask(&garbled, &["default"]).unwrap_err());
        assert!(!error.contains("example"), "{error}");
    }

    #[test]
    fn no_reason_is_a_raw_code() {
        // `ATTENTION_REASONS` of `tui_gateway/hosted_room_machine_link.py`, those of `room_link` in
        // `gateway/session_group_peers.py`, and what else a seat can be refused for.
        let reasons = "access_lapsed access_revoked access_unverified local_connection machine_removed \
            member_update_required peer_target_mismatch peer_target_unsupported profile_unknown sign_in_required \
            ssh_auth_failed ssh_host_key_changed ssh_interactive_auth ssh_unsupported_platform unreachable asleep \
            reseat_backoff api_server_required durable_run_storage_required gateway_roomlink_secret_unavailable \
            execution_policy_unsupported room_link_unavailable peer_unreachable permission_denied profile_mismatch \
            runtime_coordination_required invalid_params something_new";
        for reason in reasons.split_whitespace() {
            let text = problem(reason, "Home");
            assert!(
                !text.contains('_') && !text.contains(reason) && !text.ends_with('.'),
                "{reason}: {text}"
            );
        }
        assert_eq!(problem("sign_in_required", "Home"), "Sign in to its machine again in Hermes on Home");
        assert_eq!(problem("member_update_required", "Home"), "Its Hermes is too old. Update it there");
    }
}
