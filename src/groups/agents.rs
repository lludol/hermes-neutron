//! Which agents can take part in a new group, and what the group is made of then.

use super::{
    change::has_method,
    rooms::clean,
    saved::{Reach, Reaches},
    setup::{Guest, Place},
};
use crate::{
    ids::{ConnectionId, MemberId, ProfileId},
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
    /// What names its abilities if it can take part in a group of another machine over its public address, or why it
    /// can't.
    guest: Result<String, &'static str>,
    /// All that it lacks for that is what a saved machine doesn't need.
    lacks_address: bool,
    /// Its Hermes knows the link over a saved machine.
    has_link: bool,
    /// It can also find out which saved machines it reaches, and add agents of theirs to a group.
    pub asks_saved: bool,
}

const UPDATE: &str = "Hermes is too old there";

/// Why a profile can't take part in a group of its own machine.
pub fn not_seated(profile: &ProfileId) -> String {
    format!("Hermes doesn't let {profile} take part in groups")
}

impl Abilities {
    pub fn parse(profile: &ProfileId, answer: &Value) -> Self {
        let knows = |method: &str| has_method(answer, method);
        let is_running = answer["driver"] == true;
        let host = match () {
            _ if !knows("groups.create") => Err(UPDATE),
            _ if !is_running => Err("Hermes can't run groups there. Start its gateway"),
            _ => Ok(()),
        };
        let seats = answer["seatable_profiles"].as_array();
        let seats = seats.map(|names| names.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        let has_link = has_link(answer);
        let guest = guest(profile, answer, knows("groups.peer.invite") && knows("groups.peer.revoke"));
        // A Hermes with the link has a server of its own for this, so there it means something else.
        let is_mended = |problem: &str| {
            let needs_server = !has_link && problem == link_problem("api_server_required");
            needs_server || problem == link_problem("endpoint_required")
        };
        Self {
            installation: answer["authority_gateway_id"].as_str().unwrap_or_default().to_owned(),
            host,
            hosts_guests: answer["persistent_process"] == true
                && knows("groups.peer.register")
                && knows("groups.disband"),
            seats,
            lacks_address: guest.as_ref().is_err_and(|problem| is_mended(problem)),
            guest,
            has_link,
            asks_saved: asks_saved(answer),
        }
    }

    /// Whether it can keep a group and ask agents of saved machines for it.
    fn hosts_saved(&self) -> bool {
        self.host.is_ok() && self.hosts_guests && self.asks_saved
    }
}

fn has_link(answer: &Value) -> bool {
    answer["features"].as_array().is_some_and(|it| it.iter().any(|it| it == "saved_machine_link"))
}

/// Whether a Hermes can add agents of the machines that it has saved to a group, from the answer of
/// `groups.capabilities`. Nothing about that goes to one that doesn't say so.
pub fn asks_saved(answer: &Value) -> bool {
    has_link(answer) && has_method(answer, "groups.peer.reachable") && has_method(answer, "groups.peer.seat")
}

/// What the Hermes of a machine has to be asked about its saved machines: its installation, one of its profiles, and the
/// profiles of the agents that it may reach there. There is nothing if it can't answer, or if nobody needs it.
pub fn to_ask(agents: &[Agent], machine: &SharedString) -> Option<(String, ProfileId, Vec<ProfileId>)> {
    let home = agents.iter().filter(|it| it.place.machine == *machine);
    let (home, own) = home.filter_map(|it| Some((it, it.abilities()?))).find(|(_, own)| own.hosts_saved())?;
    let is_other = |it: &&Agent| {
        let is_other = |it: &Abilities| it.has_link && it.installation != own.installation;
        !it.is_hidden && it.abilities().is_some_and(is_other)
    };
    let mut others: Vec<_> = agents.iter().filter(is_other).map(|it| it.place.profile.clone()).collect();
    others.sort();
    others.dedup();
    (!others.is_empty()).then(|| (own.installation.clone(), home.place.profile.clone(), others))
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
    /// A machine is still being asked whether it can reach them.
    Unknown,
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
pub fn draft(
    agents: &[Agent],
    picks: &[usize],
    tried: &HashSet<SharedString>,
    reaches: &Reaches,
) -> Result<Draft, Problem> {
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
    let mut is_unknown = false;
    for machine in machines {
        match at_home(agents, &picked, machine, reaches) {
            Ok(_) if picked.len() < LEAST => return Err(Problem::TooFew),
            Ok(_) if picked.len() > MOST => return Err(Problem::TooMany),
            Ok(draft) => return Ok(draft),
            Err(Problem::Unknown) => is_unknown = true,
            Err(error) => _ = problem.get_or_insert(error),
        }
    }
    // An agent whose own machine can't have it in a group can be a guest, if there is another machine.
    if let ([one], Some(_)) = (&picked[..], &problem) {
        let own = one.abilities();
        let others = agents.iter().filter(|it| {
            let is_other = |(it, own): (&Abilities, &Abilities)| it.installation != own.installation;
            it.abilities().is_some_and(|it| it.hosts_guests) && it.abilities().zip(own).is_some_and(is_other)
        });
        for home in others {
            match way(home, one, reaches) {
                Ok(_) => return Err(Problem::TooFew),
                Err(error) => is_unknown |= error == Problem::Unknown,
            }
        }
    }
    Err(match problem {
        _ if is_unknown => Problem::Unknown,
        Some(problem) => problem,
        None => Problem::TooFew,
    })
}

/// How a machine that keeps a group can ask an agent of another one, and what names the abilities of this agent: over a
/// machine that is saved there, or else over a public address.
fn way(home: &Agent, agent: &Agent, reaches: &Reaches) -> Result<(String, Option<ConnectionId>), Problem> {
    let (Some(keeper), Some(own)) = (home.abilities(), agent.abilities()) else {
        return Err(Problem::Unknown);
    };
    let reach = reaches.get(&keeper.installation).filter(|_| keeper.asks_saved && own.has_link);
    if let Some(Reach::Known(saved)) = reach
        && let Some((connection, digest)) = saved.way(&own.installation, &agent.place.profile)
    {
        return Ok((digest, Some(connection)));
    }
    let problem = match &own.guest {
        Ok(digest) => return Ok((digest.clone(), None)),
        Err(problem) => *problem,
    };
    let name = &home.machine_name;
    Err(Problem::Never(match (keeper.asks_saved, own.has_link) {
        _ if !own.lacks_address => problem.into(),
        (false, false) => problem.into(),
        (true, false) => "Its Hermes is too old. Update it there".into(),
        (false, true) => format!("Hermes on {name} is too old to ask it. Update it there"),
        (true, true) => match reach {
            None | Some(Reach::Asking) => return Err(Problem::Unknown),
            Some(Reach::Failed) => format!("Hermes on {name} didn't say which machines it reaches"),
            Some(Reach::Known(saved)) => saved.problem(&own.installation, name),
        },
    }))
}

/// The group if this machine keeps it.
fn at_home(
    agents: &[Agent],
    picked: &[&Agent],
    machine: &SharedString,
    reaches: &Reaches,
) -> Result<Draft, Problem> {
    // Two connections can lead to the same Hermes.
    let installation = |agent: &Agent| agent.abilities().map(|it| it.installation.clone());
    let own = agents.iter().filter(|it| it.place.machine == *machine).find_map(installation);
    let is_here =
        |agent: &Agent| agent.place.machine == *machine || own.is_some() && installation(agent) == own;
    let (local, away): (Vec<&Agent>, Vec<&Agent>) = picked.iter().copied().partition(|agent| is_here(agent));
    for agent in picked {
        if let Some(Err(error)) = &agent.abilities {
            return Err(Problem::Never(error.clone()));
        }
    }
    // Any profile of the machine can keep it, but one of the agents is what the user expects.
    let others =
        agents.iter().filter(|it| it.place.machine == *machine && !local.iter().any(|l| l.place == it.place));
    let mut problem = None;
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
        problem.get_or_insert(error);
    }
    let (home, abilities) = home.ok_or_else(|| problem.map_or(Problem::Unknown, Problem::Never))?;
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
        let Some(own) = agent.abilities() else { return Err(Problem::Unknown) };
        let (digest, saved) = way(home, agent, reaches)?;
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
            saved,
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
    use crate::groups::saved;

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
        draft(agents, picks, &HashSet::new(), &Reaches::new())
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
        assert_eq!(super::draft(&all, &[0, 2, 3], &tried, &Reaches::new()).unwrap().home.machine, "Home");
    }

    /// What a Hermes says that knows saved machines, and has no public address.
    fn linked(answer: &mut Value) {
        answer["features"] = json!(["saved_machine_link"]);
        let methods = answer["methods"].as_array_mut().unwrap();
        methods.extend(["groups.peer.reachable".into(), "groups.peer.seat".into()]);
        answer["room_link"]["catalog"]["link_modes"] = json!(["relay"]);
        answer["room_link"]["catalog"]["endpoint"] = json!({"available": false, "url": null});
    }

    fn all_linked() -> Vec<Agent> {
        agents(|_, _, answer| linked(answer))
    }

    /// The answer of a home that has saved a machine as `nas`, which lends these profiles.
    fn reach(home: &str, installation: &str, profiles: &[&str], reason: Option<&str>) -> (String, Reach) {
        let catalogs: serde_json::Map<_, _> = profiles
            .iter()
            .map(|it| (it.to_string(), json!({"catalog_digest": format!("s-{it}")})))
            .collect();
        let installation = (!catalogs.is_empty()).then_some(installation);
        let row = json!({"ready": reason.is_none(), "reason": reason, "installation_id": installation,
            "catalogs": catalogs});
        (format!("install:{home}"), Reach::Known(saved::tests::saved(&[("nas", row)], false)))
    }

    fn pick_with(
        agents: &[Agent],
        picks: &[usize],
        reaches: impl IntoIterator<Item = (String, Reach)>,
    ) -> Result<Draft, Problem> {
        draft(agents, picks, &HashSet::new(), &reaches.into_iter().collect())
    }

    #[test]
    fn an_agent_can_join_over_a_saved_machine() {
        let all = all_linked();
        let reaches = [reach("Home", "install:My Server", &["default"], None)];
        let draft = pick_with(&all, &[0, 2], reaches.clone()).unwrap();
        assert_eq!((&*draft.home.machine, draft.guests[0].saved.clone()), ("Home", Some("nas".into())));
        // It is pinned as the home saw it.
        assert_eq!(draft.guests[0].digest, "s-default");
        assert_eq!(draft.members[1]["target"]["capability_digest"], "s-default");
        assert_eq!(draft.members[1]["target"]["installation_id"], "install:My Server");
        // Most of them are on the server, but only the other one can reach all of them.
        let both = [reach("Home", "install:My Server", &["default", "work"], None)];
        let draft = pick_with(&all, &[2, 3, 0], both).unwrap();
        assert_eq!((&*draft.home.machine, draft.guests.len()), ("Home", 2));

        // One profile fails there, which says nothing about the other one.
        let partly = [reach("Home", "install:My Server", &["default"], Some("profile_mismatch"))];
        assert!(pick_with(&all, &[0, 2], partly.clone()).is_ok());
        assert!(matches!(pick_with(&all, &[0, 3], partly), Err(Problem::Unknown)), "the server may reach it");

        // The saved machine comes first, also if the agent has an address.
        let open = agents(|_, _, answer| {
            let endpoint = answer["room_link"].clone();
            linked(answer);
            answer["room_link"] = endpoint;
        });
        assert_eq!(pick_with(&open, &[0, 2], reaches).unwrap().guests[0].saved, Some("nas".into()));
        let draft = pick_with(&open, &[0, 2], []).unwrap();
        assert_eq!((draft.guests[0].saved.clone(), &*draft.guests[0].digest), (None, "d-default"));
    }

    #[test]
    fn a_saved_machine_is_known_by_its_installation_only() {
        let all = all_linked();
        // Its id is the name of the machine in this app, but another one answers there.
        let catalogs = json!({"default": {"catalog_digest": "d"}});
        let row =
            json!({"ready": true, "reason": null, "installation_id": "install:other", "catalogs": catalogs});
        let named = Reach::Known(saved::tests::saved(&[("My Server", row)], false));
        let none = Reach::Known(saved::tests::saved(&[], false));
        let reaches = [("install:Home".to_owned(), named), ("install:My Server".to_owned(), none)];
        let expected = "Its machine isn't saved in Hermes on Home. Save it there";
        assert_eq!(pick_with(&all, &[0, 2], reaches), Err(Problem::Never(expected.into())));
    }

    #[test]
    fn says_what_helps_to_reach_an_agent() {
        let none = |name: &str| (format!("install:{name}"), Reach::Known(saved::tests::saved(&[], false)));
        let reason =
            |agents: &[Agent], reaches: Vec<(String, Reach)>| match pick_with(agents, &[0, 2], reaches) {
                Err(Problem::Never(reason)) => reason,
                other => panic!("{other:?}"),
            };
        let all = all_linked();
        let silent = |why| vec![reach("Home", "", &[], Some(why)), none("My Server")];
        assert_eq!(
            reason(&all, silent("unreachable")),
            "Hermes on Home can't reach it now. Is it saved there?"
        );
        assert_eq!(
            reason(&all, silent("sign_in_required")),
            "Maybe its sign-in ended. Sign in again in Hermes on Home"
        );
        // This one is another machine, since the Hermes of the agent is new enough.
        let other = "Its machine isn't saved in Hermes on Home. Save it there";
        assert_eq!(reason(&all, silent("member_update_required")), other);
        let failed = vec![("install:Home".to_owned(), Reach::Failed), none("My Server")];
        assert_eq!(reason(&all, failed), "Hermes on Home didn't say which machines it reaches");

        // While one is being asked, nothing is said.
        let asking = vec![none("Home"), ("install:My Server".to_owned(), Reach::Asking)];
        assert_eq!(pick_with(&all, &[0, 2], asking), Err(Problem::Unknown));
        assert_eq!(pick_with(&all, &[0, 2], []), Err(Problem::Unknown));

        // One of the two has an older Hermes, without an address.
        let old = |name: &'static str| {
            agents(move |machine, _, answer| match machine == name {
                true => answer["room_link"] = json!({"enabled": false, "reason": "api_server_required"}),
                false => linked(answer),
            })
        };
        assert_eq!(reason(&old("My Server"), vec![none("Home")]), "Its Hermes is too old. Update it there");
        assert_eq!(reason(&old("Home"), vec![]), "Hermes on Home is too old to ask it. Update it there");
        // What else is wrong on its machine isn't mended by that.
        let off = agents(|machine, _, answer| {
            linked(answer);
            if machine == "My Server" {
                answer["room_link"] = json!({"enabled": false, "reason": "execution_policy_unsupported"});
            }
        });
        assert_eq!(reason(&off, vec![none("My Server")]), link_problem("execution_policy_unsupported"));
    }

    #[test]
    fn asks_only_who_can_answer_about_whom_it_helps() {
        let home = |agents: &[Agent]| to_ask(agents, &"Home".into());
        let wanted = ("install:Home".to_owned(), "default".into(), vec!["default".into(), "work".into()]);
        assert_eq!(home(&all_linked()), Some(wanted));
        // An older one on either side, one without its methods, or nobody else.
        assert_eq!(home(&agents(|_, _, _| {})), None);
        for old in ["Home", "My Server"] {
            let mixed = agents(|machine, _, answer| {
                if machine != old {
                    linked(answer)
                }
            });
            assert_eq!(home(&mixed), None, "{old}");
        }
        let methods = agents(|_, _, answer| answer["features"] = json!(["saved_machine_link"]));
        assert_eq!(home(&methods), None);
        assert_eq!(home(&all_linked()[..2]), None);
        // Two connections to the same Hermes.
        let mut same = all_linked();
        for agent in &mut same[2..] {
            if let Some(Ok(abilities)) = &mut agent.abilities {
                abilities.installation = "install:Home".into();
            }
        }
        assert_eq!(home(&same), None);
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
