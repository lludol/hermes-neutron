//! Which agents can take part in a new group, and what the group is made of then.

use super::{
    rooms::clean,
    setup::{Guest, Place},
};
use crate::{
    ids::{MemberId, ProfileId},
    words,
};
use gpui::SharedString;
use serde_json::{Value, json};
use std::collections::HashSet;

/// How many agents a group has, as Hermes wants it.
pub const LEAST: usize = 2;
pub const MOST: usize = 6;

/// The version of the link between two machines that this app knows.
const PROTOCOL: u64 = 2;

/// These mean all agents in a message.
const RESERVED: [&str; 2] = ["all", "everyone"];

/// A profile that the user can choose.
#[derive(Clone, Debug)]
pub struct Agent {
    pub place: Place,
    pub machine_name: SharedString,
    /// The profile's list of chats is hidden. It can still keep a group for others.
    pub is_hidden: bool,
    /// It is missing while Hermes is being asked.
    pub abilities: Option<Result<Abilities, String>>,
}

impl Agent {
    fn abilities(&self) -> Option<&Abilities> {
        self.abilities.as_ref()?.as_ref().ok()
    }

    /// What it is called in a group of several machines.
    fn label(&self) -> String {
        label(&self.place.profile, &self.machine_name)
    }
}

fn label(profile: &ProfileId, machine: &str) -> String {
    let name = if &**profile == "default" { "Hermes" } else { profile };
    shorten(&format!("{name} · {machine}"))
}

/// The place that a profile of the group's own machine gets among its `members`. Hermes keeps the name of an agent that
/// left for only this agent, so the same profile always gets the same one, whoever else of this machine is there.
pub fn join(profile: &ProfileId, machine: &str, members: &[Value]) -> Value {
    let text = |member: &Value, name: &str| member[name].as_str().unwrap_or_default().to_lowercase();
    let is_peer = |member: &&Value| member["target"]["kind"] == "peer";
    let taken = members.iter().flat_map(|member| [text(member, "member_id"), text(member, "handle")]);
    let handle = Names(taken.collect()).add(profile, "agent");
    let is_taken = members.iter().any(|member| text(member, "member_id") == profile.to_lowercase());
    let id = if is_taken { handle.clone() } else { profile.to_string() };
    let mut member = seat(&id, profile, &handle);
    if members.iter().any(|member| is_peer(&member)) {
        member["display_name"] = label(profile, machine).into();
    }
    member
}

/// An agent on the machine that has the group.
fn seat(id: &str, profile: &ProfileId, handle: &str) -> Value {
    json!({
        "member_id": id, "profile": profile, "handle": handle,
        "target": {"kind": "local", "profile": profile},
    })
}

/// What a profile says in `groups.capabilities`.
#[derive(Clone, Debug, PartialEq)]
pub struct Abilities {
    pub installation: String,
    /// Whether it can keep a group, or why not.
    host: Result<(), &'static str>,
    /// It can keep a group that has agents of other machines.
    hosts_guests: bool,
    /// The profiles that can take part in its groups. An older Hermes doesn't say it.
    seats: Option<Vec<String>>,
    /// What names its abilities if it can take part in a group of another machine, or why it can't.
    guest: Result<String, &'static str>,
}

const UPDATE: &str = "Hermes is too old there";

/// Why a profile can't take part in a group of its own machine.
pub fn not_seated(profile: &ProfileId) -> String {
    format!("Hermes doesn't let {profile} take part in groups")
}

impl Abilities {
    pub fn parse(profile: &ProfileId, answer: &Value) -> Self {
        let knows =
            |method: &str| answer["methods"].as_array().is_some_and(|it| it.iter().any(|it| it == method));
        let is_running = answer["driver"] == true;
        let host = match () {
            _ if !knows("groups.create") => Err(UPDATE),
            _ if !is_running => Err("Hermes can't run groups there. Start its gateway"),
            _ => Ok(()),
        };
        let seats = answer["seatable_profiles"].as_array();
        let seats = seats.map(|names| names.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        Self {
            installation: answer["authority_gateway_id"].as_str().unwrap_or_default().to_owned(),
            host,
            hosts_guests: answer["persistent_process"] == true
                && knows("groups.peer.register")
                && knows("groups.disband"),
            seats,
            guest: guest(profile, answer, knows("groups.peer.invite") && knows("groups.peer.revoke")),
        }
    }
}

/// Whether a profile can work for a group of another machine.
fn guest(profile: &ProfileId, answer: &Value, can_invite: bool) -> Result<String, &'static str> {
    if !can_invite {
        return Err(UPDATE);
    }
    let link = &answer["room_link"];
    if link["enabled"] != true {
        return Err(link_problem(link["reason"].as_str().unwrap_or_default()));
    }
    let catalog = &link["catalog"];
    let has = |name: &str, wanted: Value| catalog[name].as_array().is_some_and(|it| it.contains(&wanted));
    let is_reachable =
        catalog["endpoint"]["available"] == true && catalog["endpoint"]["url"].as_str().is_some();
    if !is_reachable {
        return Err(link_problem("endpoint_required"));
    }
    if catalog["persistent_process"] != true {
        return Err(link_problem("persistent_process_required"));
    }
    let is_known = has("protocol_versions", PROTOCOL.into())
        && has("link_modes", "direct".into())
        && catalog["text"] == true
        && catalog["execution_policy"]["target_profile"] == **profile
        && catalog["installation_id"] == answer["authority_gateway_id"];
    match catalog["catalog_digest"].as_str() {
        Some(digest) if is_known && !digest.is_empty() => Ok(digest.to_owned()),
        _ => Err("Its Hermes and this app don't fit together"),
    }
}

/// Why a machine doesn't lend its agents, in plain words.
pub fn link_problem(reason: &str) -> &'static str {
    match reason {
        "api_server_required" => "Other machines can't ask it. Turn on the API server of its Hermes",
        "endpoint_required" => "Other machines can't ask it. Its Hermes has no public address",
        "durable_run_storage_required" => "Its Hermes can't keep the work of other machines",
        "gateway_roomlink_secret_unavailable" => "Its Hermes has no secret for other machines",
        "execution_policy_unsupported" => "Its approvals are off, so other machines can't ask it",
        "persistent_process_required" => "Its Hermes only runs while it is used",
        "permission_denied" => "Your login may not lend it",
        _ => "It can't take part in groups of other machines",
    }
}

/// Why there is no group yet.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    TooFew,
    TooMany,
    /// These agents can't be together.
    Never(String),
}

/// What a group is made of, without its name and its id.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub home: Place,
    pub home_name: SharedString,
    pub authority: String,
    pub members: Vec<Value>,
    pub guests: Vec<Guest>,
    /// It is made from the names of the agents.
    pub usual_name: String,
}

/// Finds out how the picked agents can be in one group. One machine keeps it. Some may have been tried, and
/// couldn't reach the others.
pub fn draft(agents: &[Agent], picks: &[usize], tried: &HashSet<SharedString>) -> Result<Draft, Problem> {
    let picked: Vec<&Agent> = picks.iter().filter_map(|index| agents.get(*index)).collect();
    let mut machines: Vec<&SharedString> = Vec::new();
    for agent in &picked {
        if !machines.contains(&&agent.place.machine) {
            machines.push(&agent.place.machine);
        }
    }
    // The one that most of them are on.
    let count = |machine: &SharedString| picked.iter().filter(|it| it.place.machine == *machine).count();
    machines.sort_by_key(|machine| (tried.contains(*machine), std::cmp::Reverse(count(machine))));
    let mut problem = None;
    for machine in machines {
        match at_home(agents, &picked, machine) {
            Ok(_) if picked.len() < LEAST => return Err(Problem::TooFew),
            Ok(_) if picked.len() > MOST => return Err(Problem::TooMany),
            Ok(draft) => return Ok(draft),
            Err(error) => _ = problem.get_or_insert(error),
        }
    }
    // An agent whose own machine can't have it in a group can be a guest, if there is another machine.
    let is_other = |own: &Abilities| {
        agents
            .iter()
            .filter_map(Agent::abilities)
            .any(|it| it.installation != own.installation && it.hosts_guests)
    };
    let is_guest = |agent: &Agent| agent.abilities().is_some_and(|it| it.guest.is_ok() && is_other(it));
    match (&picked[..], problem) {
        ([], _) | (_, None) => Err(Problem::TooFew),
        ([one], Some(_)) if is_guest(one) => Err(Problem::TooFew),
        (_, Some(problem)) => Err(Problem::Never(problem)),
    }
}

/// The group if this machine keeps it.
fn at_home(agents: &[Agent], picked: &[&Agent], machine: &SharedString) -> Result<Draft, String> {
    // Two connections can lead to the same Hermes.
    let installation = |agent: &Agent| agent.abilities().map(|it| it.installation.clone());
    let own = agents.iter().filter(|it| it.place.machine == *machine).find_map(installation);
    let is_here =
        |agent: &Agent| agent.place.machine == *machine || own.is_some() && installation(agent) == own;
    let (local, away): (Vec<&Agent>, Vec<&Agent>) = picked.iter().copied().partition(|agent| is_here(agent));
    for agent in picked {
        if let Some(Err(error)) = &agent.abilities {
            return Err(error.clone());
        }
    }
    // Any profile of the machine can keep it, but one of the agents is what the user expects.
    let others =
        agents.iter().filter(|it| it.place.machine == *machine && !local.iter().any(|l| l.place == it.place));
    let mut problem = "It isn't known yet whether that works".to_owned();
    let mut home = None;
    for agent in local.iter().copied().chain(others) {
        let Some(abilities) = agent.abilities() else { continue };
        let missing = local.iter().find(|it| {
            abilities.seats.as_ref().is_some_and(|seats| !seats.iter().any(|seat| *seat == *it.place.profile))
        });
        let error = match (abilities.host, missing) {
            (Err(error), _) => error.to_owned(),
            (Ok(()), Some(missing)) => not_seated(&missing.place.profile),
            (Ok(()), None) if !away.is_empty() && !abilities.hosts_guests => {
                format!("Hermes on {} can't ask agents of other machines", agent.machine_name)
            }
            (Ok(()), None) => {
                home = Some((agent, abilities));
                break;
            }
        };
        // What the first one says is about what the user picked.
        if problem.starts_with("It isn't known") {
            problem = error;
        }
    }
    let (home, abilities) = home.ok_or(problem)?;
    let mut members = Vec::new();
    let mut guests = Vec::new();
    let mut names = Names::default();
    let has_guests = !away.is_empty();
    for agent in &local {
        let profile = &agent.place.profile;
        let handle = names.add(profile, "agent");
        names.0.insert(profile.to_lowercase());
        let mut member = seat(profile, profile, &handle);
        if has_guests {
            member["display_name"] = agent.label().into();
        }
        members.push(member);
    }
    for agent in &away {
        let Some(own) = agent.abilities() else { return Err("It isn't known yet whether that works".into()) };
        let digest = own.guest.clone().map_err(str::to_owned)?;
        let handle = names.add(&agent.place.profile, &slug(&agent.machine_name));
        members.push(json!({
            "member_id": handle, "profile": agent.place.profile, "handle": handle, "display_name": agent.label(),
            "target": {
                "kind": "peer", "peer_id": own.installation, "installation_id": own.installation,
                "profile": agent.place.profile, "capability_digest": digest,
            },
        }));
        let place = agent.place.clone();
        guests.push(Guest {
            place,
            member: MemberId::new(handle),
            installation: own.installation.clone(),
            digest,
        });
    }
    let labels = picked.iter().map(|agent| match has_guests {
        true => agent.label(),
        false => agent.place.profile.to_string(),
    });
    Ok(Draft {
        home: home.place.clone(),
        home_name: home.machine_name.clone(),
        authority: abilities.installation.clone(),
        members,
        guests,
        usual_name: usual_name(&labels.collect::<Vec<_>>()),
    })
}

/// The names that messages use for the agents. Hermes doesn't tell upper and lower case apart in them.
#[derive(Default)]
struct Names(HashSet<String>);

impl Names {
    /// Finds a name for a profile. If it is taken, it gets an `end`.
    fn add(&mut self, profile: &ProfileId, end: &str) -> String {
        let base = if &**profile == "default" { "hermes" } else { profile };
        let is_free =
            |name: &str| !RESERVED.contains(&&*name.to_lowercase()) && !self.0.contains(&name.to_lowercase());
        let longer = [base.to_owned(), format!("{base}-{end}")].into_iter();
        let mut names = longer.chain((2..).map(|number| format!("{base}-{end}-{number}")));
        let name = names.find(|name| is_free(name)).unwrap_or_default();
        self.0.insert(name.to_lowercase());
        name
    }
}

/// The name of a machine as a part of a name in messages.
fn slug(name: &str) -> String {
    let part = |it: char| if it.is_ascii_alphanumeric() || it == '_' { it.to_ascii_lowercase() } else { '-' };
    let name: String = name.chars().map(part).collect();
    let words = name.split('-').filter(|word| !word.is_empty()).collect::<Vec<_>>().join("-");
    if words.is_empty() { "other".into() } else { words.chars().take(40).collect() }
}

fn usual_name(names: &[String]) -> String {
    shorten(&match names.len() {
        0..=3 => words::names(names),
        count => format!("{} and {} more", names[..2].join(", "), count - 2),
    })
}

/// The name of a group as Hermes takes it.
pub fn shorten(name: &str) -> String {
    clean(name).unwrap_or_default()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// What a new Hermes says about a profile.
    pub fn answer(installation: &str, profile: &str, seats: &[&str]) -> Value {
        json!({
            "protocol_version": 2, "driver": true, "persistent_process": true,
            "authority_gateway_id": installation, "features": ["peer_renewal_horizon"],
            "methods": ["groups.create", "groups.disband", "groups.peer.invite", "groups.peer.register",
                "groups.peer.revoke"],
            "seatable_profiles": seats,
            "room_link": {"enabled": true, "profile": profile, "catalog": {
                "installation_id": installation, "protocol_versions": [2], "link_modes": ["direct"],
                "persistent_process": true, "text": true, "attachments": false,
                "execution_policy": {"target_profile": profile}, "catalog_digest": format!("d-{profile}"),
                "endpoint": {"available": true, "url": "https://server.example"},
            }},
        })
    }

    fn agent(machine: &'static str, profile: &'static str, answer: Value) -> Agent {
        Agent {
            place: Place { machine: machine.into(), profile: profile.into() },
            machine_name: machine.into(),
            is_hidden: false,
            abilities: Some(Ok(Abilities::parse(&profile.into(), &answer))),
        }
    }

    /// Two profiles on one machine, and two on another one.
    fn agents(change: impl Fn(&str, &str, &mut Value)) -> Vec<Agent> {
        let all = [("Home", "default"), ("Home", "work"), ("My Server", "default"), ("My Server", "work")];
        let make = |(machine, profile): (&'static str, &'static str)| {
            let mut answer = answer(&format!("install:{machine}"), profile, &["default", "work"]);
            change(machine, profile, &mut answer);
            agent(machine, profile, answer)
        };
        all.into_iter().map(make).collect()
    }

    fn pick(agents: &[Agent], picks: &[usize]) -> Result<Draft, Problem> {
        draft(agents, picks, &HashSet::new())
    }

    fn handles(draft: &Draft) -> Vec<(&str, &str)> {
        let text = |member: &'_ Value, name: &str| member[name].as_str().unwrap().to_owned().leak() as &str;
        draft.members.iter().map(|it| (text(it, "member_id"), text(it, "handle"))).collect()
    }

    #[test]
    fn puts_agents_of_one_machine_together() {
        let draft = pick(&agents(|_, _, _| {}), &[0, 1]).unwrap();
        assert_eq!(draft.home, Place { machine: "Home".into(), profile: "default".into() });
        assert_eq!(handles(&draft), [("default", "hermes"), ("work", "work")]);
        assert_eq!(draft.members[1]["target"], json!({"kind": "local", "profile": "work"}));
        assert!(draft.guests.is_empty() && draft.members[0].get("display_name").is_none());
        assert_eq!(draft.usual_name, "default and work");
    }

    #[test]
    fn puts_agents_of_two_machines_together() {
        let all = agents(|_, _, _| {});
        let draft = pick(&all, &[0, 2]).unwrap();
        assert_eq!((&*draft.home.machine, &*draft.authority), ("Home", "install:Home"));
        // Both are the profile `default`.
        assert_eq!(handles(&draft), [("default", "hermes"), ("hermes-my-server", "hermes-my-server")]);
        assert_eq!(draft.usual_name, "Hermes · Home and Hermes · My Server");
        assert_eq!(draft.members[1]["display_name"], "Hermes · My Server");
        let target = json!({"kind": "peer", "peer_id": "install:My Server",
            "installation_id": "install:My Server", "profile": "default", "capability_digest": "d-default"});
        assert_eq!(draft.members[1]["target"], target);
        assert_eq!(draft.guests[0].member, "hermes-my-server".into());

        // Most of them are on the server, so it keeps the group.
        let most = pick(&all, &[0, 2, 3]).unwrap();
        assert_eq!((&*most.home.machine, most.guests.len()), ("My Server", 1));
        // The server couldn't reach the other one before.
        let tried = HashSet::from(["My Server".into()]);
        assert_eq!(super::draft(&all, &[0, 2, 3], &tried).unwrap().home.machine, "Home");
    }

    #[test]
    fn says_how_many_agents_a_group_has() {
        let all = agents(|_, _, _| {});
        assert_eq!(pick(&all, &[]), Err(Problem::TooFew));
        assert_eq!(pick(&all, &[1]), Err(Problem::TooFew));
        let seats = ["a", "b", "c", "d", "e", "f", "g"];
        let many: Vec<_> = seats.iter().map(|name| agent("Home", name, answer("i", name, &seats))).collect();
        assert_eq!(pick(&many, &[0, 1, 2, 3, 4, 5]).unwrap().usual_name, "a, b and 4 more");
        assert_eq!(pick(&many, &[0, 1, 2, 3, 4, 5, 6]), Err(Problem::TooMany));
    }

    #[test]
    fn says_why_agents_cannot_be_together() {
        let reason = |agents: &[Agent], picks: &[usize]| match pick(agents, picks) {
            Err(Problem::Never(reason)) => reason,
            other => panic!("{other:?}"),
        };
        let no_seat = agents(|_, _, answer| answer["seatable_profiles"] = json!(["default"]));
        assert_eq!(reason(&no_seat, &[0, 1]), "Hermes doesn't let work take part in groups");
        // Alone it could still be a guest of the other machine, if there is one.
        assert_eq!(pick(&no_seat, &[1]), Err(Problem::TooFew));
        assert_eq!(reason(&no_seat[..2], &[1]), "Hermes doesn't let work take part in groups");

        // Neither can ask the other one.
        let closed = agents(|_, _, answer| {
            answer["room_link"] = json!({"enabled": false, "reason": "endpoint_required"});
        });
        assert_eq!(reason(&closed, &[0, 2]), "Other machines can't ask it. Its Hermes has no public address");
        assert!(pick(&closed, &[0, 1]).is_ok(), "that needs no link");

        // Only one of the two can be asked, so the other one keeps the group.
        let one_way = agents(|machine, _, answer| {
            if machine == "Home" {
                answer["room_link"] = json!({"enabled": false, "reason": "endpoint_required"});
            }
        });
        assert_eq!(pick(&one_way, &[2, 0]).unwrap().home.machine, "Home");

        let old = agents(|_, _, answer| answer["methods"] = json!(["groups.list"]));
        assert_eq!(reason(&old, &[0]), UPDATE);
        let mut lost = agents(|_, _, _| {});
        lost[1].abilities = Some(Err("Hermes doesn't answer.".into()));
        assert_eq!(reason(&lost, &[0, 1]), "Hermes doesn't answer.");
    }

    #[test]
    fn another_profile_can_keep_the_group() {
        // The gateway of one profile doesn't run, but that of the other one does.
        let all = agents(|_, profile, answer| {
            if profile == "default" {
                answer["driver"] = false.into();
            }
        });
        let draft = pick(&all, &[0, 1]).unwrap();
        assert_eq!(draft.home.profile, "work".into());
        // It can still be a guest, for which it needs somebody else.
        assert_eq!(pick(&agents(|_, _, answer| answer["driver"] = false.into()), &[0]), Err(Problem::TooFew));
    }

    #[test]
    fn checks_a_guest() {
        let guest = |change: fn(&mut Value)| {
            let mut answer = answer("i", "work", &["work"]);
            change(&mut answer);
            Abilities::parse(&"work".into(), &answer).guest
        };
        assert_eq!(guest(|_| {}), Ok("d-work".into()));
        assert!(guest(|it| it["room_link"]["catalog"]["protocol_versions"] = json!([1])).is_err());
        assert!(guest(|it| it["room_link"]["catalog"]["installation_id"] = "other".into()).is_err());
        assert!(
            guest(|it| it["room_link"]["catalog"]["execution_policy"]["target_profile"] = "x".into())
                .is_err()
        );
        assert!(guest(|it| it["room_link"]["catalog"]["endpoint"]["available"] = false.into()).is_err());
        assert_eq!(guest(|it| it["methods"] = json!([])), Err(UPDATE));
    }

    #[test]
    fn names_are_right_for_messages() {
        let mut names = Names::default();
        let mut add = |profile: &str, end: &str| names.add(&profile.into(), end);
        assert_eq!(add("default", "agent"), "hermes");
        assert_eq!(add("Hermes", "server"), "Hermes-server");
        assert_eq!(add("hermes", "server"), "hermes-server-2");
        assert_eq!(add("All", "agent"), "All-agent");
        assert_eq!([slug("My  Server (2)"), slug("家")], ["my-server-2", "other"]);
        assert_eq!(shorten(&"x ".repeat(300)).chars().count(), 80);
    }
}
