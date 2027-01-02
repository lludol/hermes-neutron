//! The Hermes gateway's HTTP API. Every call blocks, so run it off the UI thread.

use crate::{
    aside::{About, Aside},
    config::{Config, is_local},
    files::Transfer,
    ids::{ChatId, KanbanId, ProfileId},
    joined,
    projects::Location,
    refs,
    seen::Reading,
    tags::Tag,
};
use anyhow::{Result, anyhow};
use futures::channel::oneshot;
use gpui::{App, SharedString, Task};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::{self, Write},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use ureq::{
    Agent, AsSendBody, Body,
    http::{self, Method, Response, Uri},
};

/// The most rows that the gateway returns at once.
const PAGE_SIZE: usize = 500;

/// How many chats an update of the list reads.
const RECENT: usize = 50;

/// How many chats a search in the messages of a profile finds at most.
const MAX_HITS: usize = 30;

/// Runs that nobody chats in: editors, scheduled and scripted runs, and workers. The official app leaves
/// them out of its list too.
const HIDDEN_SOURCES: &str = "acp,cron,kanban,oneshot,subagent,tool";

/// The same without the runs of routines, since the user can archive their results.
const HIDDEN_IN_ARCHIVE: &str = "acp,kanban,oneshot,subagent,tool";

/// Hermes has no such task any more, or its kanban plugin is off.
pub const NO_TASK: &str =
    "Hermes has no more about this task. It was deleted, or the kanban board is turned off.";

/// How Hermes says that it doesn't have a chat.
const NO_CHAT: &str = "Session not found";

/// Files can be large, and connections slow.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(600);

/// How long a download may stand still.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// The gateway's username and password login.
const PASSWORD_PROVIDER: &str = "basic";

#[derive(Debug, Deserialize)]
pub struct Chat {
    pub id: ChatId,
    title: Option<String>,
    preview: Option<String>,
    profile: Option<ProfileId>,
    last_active: Option<f64>,
    started_at: Option<f64>,
    unread: Option<bool>,
    last_read_at: Option<f64>,
    #[serde(default)]
    pub archived: bool,
    source: Option<String>,
    /// 1 if Hermes archived it by itself, since nothing happened in it for long.
    auto_archived: Option<u8>,
    #[serde(default)]
    pub pinned: bool,
    /// The ids that the chat had before Hermes shortened its history.
    #[serde(rename = "_lineage_ids")]
    lineage: Option<Vec<ChatId>>,
    project_id: Option<SharedString>,
    cwd: Option<String>,
    git_repo_root: Option<String>,
}

/// A chat in whose messages a search found something.
#[derive(Deserialize)]
pub struct Hit {
    #[serde(flatten)]
    pub chat: Chat,
    /// The words around it, with `>>>` and `<<<` around the hits.
    pub snippet: Option<String>,
}

impl Chat {
    /// Whether Hermes or the user gave it a title.
    pub fn is_named(&self) -> bool {
        self.title.as_ref().is_some_and(|title| !title.trim().is_empty())
    }

    /// The title on one line, or else the start of the first message.
    pub fn title(&self) -> String {
        // The first message may start with the paths of its files.
        let preview = self.preview.as_deref().map(joined::preview).map(refs::authored_preview);
        let preview = preview.map(refs::summary);
        let title = self.title.as_ref().map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "));
        [title, preview]
            .into_iter()
            .flatten()
            .find(|text| !text.is_empty())
            .unwrap_or_else(|| "Untitled".into())
    }

    pub fn profile(&self) -> ProfileId {
        self.profile.clone().unwrap_or_else(|| ProfileId::new("default"))
    }

    /// When the chat last changed, in seconds since the Unix epoch.
    pub fn updated_at(&self) -> Option<f64> {
        self.last_active.or(self.started_at).filter(|time| *time > 0.)
    }

    pub fn reading(&self) -> Reading {
        Reading::new(self.unread, self.last_read_at)
    }

    /// Whether the archive shows it, if it is there. Runs of routines are only there for the user if the user archived
    /// them, and not if Hermes did that by itself with all that are old.
    fn is_in_archive(&self) -> bool {
        self.source.as_deref() != Some("cron") || self.auto_archived == Some(0)
    }

    pub fn location(&self) -> Location {
        Location {
            project: self.project_id.clone(),
            folder: self.cwd.clone(),
            repository: self.git_repo_root.clone(),
        }
    }

    /// The other ids that Hermes may use for this chat.
    pub fn other_ids(&self) -> impl Iterator<Item = &ChatId> {
        self.lineage.iter().flatten().filter(|id| **id != self.id)
    }
}

#[derive(Default)]
pub struct ChatList {
    /// The most recent first.
    pub chats: Vec<Chat>,
    /// Profiles that the gateway couldn't read.
    pub failed_profiles: Vec<ProfileId>,
}

#[derive(Deserialize)]
struct Page {
    sessions: Vec<Chat>,
    #[serde(default)]
    total: usize,
    #[serde(default)]
    errors: Vec<ProfileError>,
}

#[derive(Deserialize)]
struct ProfileError {
    #[serde(default)]
    profile: ProfileId,
}

#[derive(Serialize)]
struct Login<'a> {
    provider: &'a str,
    username: &'a str,
    password: &'a str,
}

/// Where the gateway has stored an image.
#[derive(Deserialize)]
pub struct Upload {
    pub path: String,
    pub mime_type: String,
}

/// A chat isn't marked as read, since it has something that the user hasn't seen.
pub const HAS_NEWS: &str = "has_news";

/// What the gateway says to a change of a chat, or why it refuses.
pub type Change = Result<(), String>;

/// What a chat was like when somebody looked at it. A change that is made with it is refused once that is over.
#[derive(Clone)]
pub struct Version {
    /// Names the change, so that the gateway makes it only once.
    request: String,
    revision: u64,
    generation: Option<u64>,
}

#[cfg(test)]
impl Version {
    pub fn any() -> Self {
        Self { request: "request".into(), revision: 1, generation: None }
    }
}

fn chat_url(gateway: &str, chat: &ChatId) -> String {
    format!("{gateway}/api/sessions/{}", escape(chat))
}

/// Makes a text one part of an address.
pub fn escape(text: &str) -> String {
    let mut url = String::new();
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => url.push(byte.into()),
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

/// The answer to a request, or the gateway's reason to refuse it. An ended login stays an error.
fn outcome(mut answer: Response<Body>) -> Result<Result<Value, String>, ureq::Error> {
    let status = answer.status();
    if status == 401 {
        return Err(ureq::Error::StatusCode(401));
    }
    if status.is_success() {
        return answer.body_mut().read_json().map(Ok);
    }
    let answer: Value = answer.body_mut().read_json().unwrap_or_default();
    Ok(Err(answer["detail"].as_str().map_or_else(|| format!("error {}", status.as_u16()), str::to_owned)))
}

/// An older Hermes may ignore that a chat is marked.
fn is_marked(answer: Value) -> Change {
    answer.get("unread").map(drop).ok_or_else(|| "not_found".into())
}

pub fn is_outdated(refusal: &str) -> bool {
    matches!(refusal, "revision_conflict" | "stale_generation")
}

/// Reads an address on the web, which gets no cookies.
pub fn fetch_public(url: &str, max_size: u64) -> Result<Vec<u8>> {
    let agent: Agent = Agent::config_builder()
        .https_only(true)
        .max_redirects(3)
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .into();
    let mut answer = agent.get(url).call().map_err(|error| anyhow!("Can't get the image: {error}"))?;
    let body = answer.body_mut().with_config().limit(max_size).read_to_vec();
    body.map_err(|error| anyhow!("Can't get the image: {error}"))
}

/// A request to a part of the API that this file doesn't know.
pub struct Request {
    pub method: Method,
    /// With the query, and without the address of the machine.
    pub path: String,
    pub body: Option<Value>,
    /// How long the answer may take, if that is longer than usual.
    pub patience: Option<Duration>,
}

/// A signed-in client, which holds the session's cookies in memory only. Clones share them.
#[derive(Clone)]
pub struct Client {
    agent: Agent,
    url: String,
}

impl Client {
    pub fn sign_in(config: &Config) -> Result<Self, SignInError> {
        let uri: Uri = config
            .url
            .parse()
            .map_err(|_| SignInError::Refused(anyhow!("The machine's address is not valid.")))?;
        let agent: Agent = Agent::config_builder()
            .https_only(!uri.host().is_some_and(is_local))
            // The password must not follow a redirect to another host.
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into();
        agent
            .post(format!("{}/auth/password-login", config.url))
            .send_json(Login {
                provider: PASSWORD_PROVIDER,
                username: &config.username,
                password: &config.password,
            })
            .map_err(|error| match error {
                ureq::Error::StatusCode(401) => {
                    SignInError::Refused(anyhow!("Hermes refused the username or password."))
                }
                ureq::Error::StatusCode(429) => {
                    SignInError::Refused(anyhow!("Too many login attempts. Wait a minute."))
                }
                other => SignInError::Failed(anyhow!("Can't sign in to Hermes: {other}")),
            })?
            // Reading the answer to its end lets the next request reuse the connection.
            .body_mut()
            .read_to_vec()
            .map_err(|error| SignInError::Failed(anyhow!("Can't sign in to Hermes: {error}")))?;
        Ok(Self { agent, url: config.url.clone() })
    }

    /// All chats of all profiles, without `HIDDEN_SOURCES` and chats that have no message.
    pub fn chats(&self) -> Result<ChatList, ureq::Error> {
        self.list(false)
    }

    /// The same for the archived chats, which `chats` doesn't have, with the results of routines that the user archived.
    pub fn archived_chats(&self) -> Result<ChatList, ureq::Error> {
        self.list(true)
    }

    fn list(&self, is_archived: bool) -> Result<ChatList, ureq::Error> {
        let mut list = ChatList::default();
        let mut seen = HashSet::new();
        let mut offset = 0;
        loop {
            let page = self.page(is_archived, PAGE_SIZE, offset)?;
            let is_empty = page.sessions.is_empty();
            // Pinned chats can come again with a later page.
            list.chats.extend(
                page.sessions
                    .into_iter()
                    // Pinned chats come in any case.
                    .filter(|chat| chat.archived == is_archived && (!is_archived || chat.is_in_archive()))
                    .filter(|chat| seen.insert((chat.profile(), chat.id.clone()))),
            );
            list.failed_profiles = page.errors.into_iter().map(|error| error.profile).collect();
            offset += PAGE_SIZE;
            if is_empty || offset >= page.total {
                return Ok(list);
            }
        }
    }

    /// The chats that changed last, and all pinned ones.
    pub fn recent_chats(&self) -> Result<Vec<Chat>, ureq::Error> {
        let chats = self.page(false, RECENT, 0)?.sessions;
        Ok(chats.into_iter().filter(|chat| !chat.archived).collect())
    }

    /// When a chat last changed, and whether it was read. The time is missing if Hermes is too old for that.
    pub fn reading(&self, profile: &ProfileId, chat: &ChatId) -> Result<(Option<f64>, Reading), ureq::Error> {
        // The rest of the answer isn't quite like a chat of the list.
        #[derive(Deserialize)]
        struct Details {
            last_active: Option<f64>,
            unread: Option<bool>,
            last_read_at: Option<f64>,
        }
        let request = self.agent.get(chat_url(&self.url, chat)).query("profile", &**profile);
        let details: Details = request.call()?.body_mut().read_json()?;
        Ok((details.last_active, Reading::new(details.unread, details.last_read_at)))
    }

    /// Whether a chat is the run of a routine. That stays so when the user goes on with it.
    pub fn is_run(&self, profile: &ProfileId, chat: &ChatId) -> Result<bool, ureq::Error> {
        #[derive(Deserialize)]
        struct Details {
            source: Option<String>,
        }
        let request = self.agent.get(chat_url(&self.url, chat)).query("profile", &**profile);
        let details: Details = request.call()?.body_mut().read_json()?;
        Ok(details.source.as_deref() == Some("cron"))
    }

    /// Searches in the messages of a profile, also in those of its archived chats.
    pub fn search(&self, profile: &ProfileId, text: &str) -> Result<Vec<Hit>, ureq::Error> {
        #[derive(Deserialize)]
        struct Hits {
            results: Vec<Hit>,
        }
        let answer: Hits = self
            .agent
            .get(format!("{}/api/sessions/search", self.url))
            .query("q", text)
            .query("profile", &**profile)
            .query("exclude_sources", HIDDEN_SOURCES)
            .query("limit", MAX_HITS.to_string())
            .call()?
            .body_mut()
            .read_json()?;
        Ok(answer.results)
    }

    /// The names of all profiles.
    pub fn profiles(&self) -> Result<Vec<ProfileId>, ureq::Error> {
        #[derive(Deserialize)]
        struct Profiles {
            profiles: Vec<Profile>,
        }
        #[derive(Deserialize)]
        struct Profile {
            name: ProfileId,
        }
        let answer: Profiles =
            self.agent.get(format!("{}/api/profiles", self.url)).call()?.body_mut().read_json()?;
        Ok(answer.profiles.into_iter().map(|profile| profile.name).collect())
    }

    /// The tags of all chats by their ids, if `profile` has the plugin Chat Tags. Without a profile, the
    /// gateway takes its own.
    pub fn tags(&self, profile: Option<&ProfileId>) -> Result<Option<HashMap<ChatId, Tag>>, ureq::Error> {
        #[derive(Deserialize)]
        struct Tags {
            tags: HashMap<ChatId, String>,
        }
        let request = self.agent.get(format!("{}/api/plugins/chat-tags/tags", self.url));
        let answer = request.query_pairs(profile.map(|name| ("profile", &**name))).call();
        let answer: Tags = match answer {
            Err(ureq::Error::StatusCode(403 | 404)) => return Ok(None),
            answer => answer?.body_mut().read_json()?,
        };
        let tags = answer.tags.into_iter().filter_map(|(id, name)| Some((id, Tag::parse(&name)?)));
        Ok(Some(tags.collect()))
    }

    /// All that Hermes has about a task on its kanban board, or why it doesn't say it. The boards belong to all
    /// profiles, so none is named.
    pub fn task(&self, id: &KanbanId, board: &str) -> Result<Result<Value, String>, ureq::Error> {
        let request = self.agent.get(format!("{}/api/plugins/kanban/tasks/{}", self.url, escape(id)));
        match request.query("board", board).call() {
            Err(ureq::Error::StatusCode(403 | 404)) => Ok(Err(NO_TASK.into())),
            Err(ureq::Error::StatusCode(code)) if code != 401 => {
                Ok(Err(format!("Hermes couldn't read this task. It failed with the error {code}.")))
            }
            answer => answer?.body_mut().read_json().map(Ok),
        }
    }

    fn page(&self, is_archived: bool, limit: usize, offset: usize) -> Result<Page, ureq::Error> {
        let hidden = if is_archived { HIDDEN_IN_ARCHIVE } else { HIDDEN_SOURCES };
        self.agent
            .get(format!("{}/api/profiles/sessions", self.url))
            .query("profile", "all")
            .query("order", "recent")
            .query("archived", if is_archived { "only" } else { "exclude" })
            .query("exclude_sources", hidden)
            .query("min_messages", "1")
            .query("limit", limit.to_string())
            .query("offset", offset.to_string())
            .call()?
            .body_mut()
            .read_json()
    }

    /// Takes a chat out of the list, or puts it back.
    pub fn archive(
        &self,
        profile: &ProfileId,
        chat: &ChatId,
        is_archived: bool,
    ) -> Result<Change, ureq::Error> {
        let change = match is_archived {
            true => json!({"archived": true, "pinned": false}),
            false => json!({"archived": false}),
        };
        Ok(self.change(profile, chat, change)?.map(drop))
    }

    /// Takes a chat out of the list if it is still as it was at `version`. It asks only once, so that the caller can look
    /// again before the next try.
    pub fn archive_at(
        &self,
        profile: &ProfileId,
        chat: &ChatId,
        version: &Version,
    ) -> Result<Change, ureq::Error> {
        let change = json!({"archived": true, "pinned": false});
        Ok(self.change_at(profile, chat, change, version)?.map(drop))
    }

    /// The name of a chat, which is empty if it has none.
    pub fn title(&self, profile: &ProfileId, chat: &ChatId) -> Result<String, ureq::Error> {
        let request = self.agent.get(chat_url(&self.url, chat)).query("profile", &**profile);
        let details: Value = request.call()?.body_mut().read_json()?;
        Ok(details["title"].as_str().unwrap_or_default().to_owned())
    }

    /// The ids that a chat has had from this one on, up to the one that it has now, or nothing if Hermes doesn't have it.
    pub fn lineage(&self, profile: &ProfileId, chat: &ChatId) -> Result<Option<Vec<ChatId>>, ureq::Error> {
        let request = self.agent.get(format!("{}/latest-descendant", chat_url(&self.url, chat)));
        let request = request.query("profile", &**profile).config().http_status_as_error(false).build();
        let mut answer = request.call()?;
        let status = answer.status();
        let said: Value = answer.body_mut().read_json().unwrap_or_default();
        if status.is_success() {
            let ids = said["path"].as_array().into_iter().flatten().filter_map(Value::as_str);
            return Ok(Some(ids.map(|id| ChatId::new(id.to_owned())).collect()));
        }
        // A Hermes that doesn't know the question says it with other words.
        match said["detail"] == NO_CHAT {
            true => Ok(None),
            false => Err(ureq::Error::StatusCode(status.as_u16())),
        }
    }

    /// Keeps a chat above the others, or not any more. The official app shows the same pins.
    pub fn pin(&self, profile: &ProfileId, chat: &ChatId, is_pinned: bool) -> Result<Change, ureq::Error> {
        Ok(self.change(profile, chat, json!({"pinned": is_pinned}))?.map(drop))
    }

    /// Marks a chat as unread, or as read if there is what the user saw of it, as for `mark_read`.
    pub fn mark(
        &self,
        profile: &ProfileId,
        chat: &ChatId,
        is_unread: bool,
        seen: Option<(f64, bool)>,
    ) -> Result<Change, ureq::Error> {
        match seen {
            _ if is_unread => self.mark_unread(profile, chat),
            Some((updated_at, was_unread)) => self.mark_read(profile, chat, updated_at, was_unread),
            None => Ok(Err("not_found".into())),
        }
    }

    fn mark_unread(&self, profile: &ProfileId, chat: &ChatId) -> Result<Change, ureq::Error> {
        Ok(self.change(profile, chat, json!({"unread": true}))?.and_then(is_marked))
    }

    /// Marks a chat as read if the last change in it is the one that the user saw. Hermes only knows “up to now”, and
    /// would take what came later for read too. `was_unread` says whether the user saw it after somebody marked it.
    fn mark_read(
        &self,
        profile: &ProfileId,
        chat: &ChatId,
        updated_at: f64,
        was_unread: bool,
    ) -> Result<Change, ureq::Error> {
        let check = || {
            let (changed_at, reading) = self.reading(profile, chat)?;
            let is_seen = changed_at.is_some_and(|time| time <= updated_at);
            Ok(is_seen && (was_unread || reading != Reading::Unread))
        };
        Ok(self.change_if(profile, chat, json!({"unread": false}), check)?.and_then(is_marked))
    }

    pub fn rename(&self, profile: &ProfileId, chat: &ChatId, title: &str) -> Result<Change, ureq::Error> {
        Ok(self.change(profile, chat, json!({"title": title}))?.map(drop))
    }

    /// Puts a chat into a project, or takes it out of its project. It keeps its folder.
    pub fn assign(
        &self,
        profile: &ProfileId,
        chat: &ChatId,
        project: Option<&str>,
    ) -> Result<Change, ureq::Error> {
        let membership = match project {
            Some(id) => json!({"state": "assigned", "project_id": id}),
            None => json!({"state": "detached"}),
        };
        let answer = self.change(profile, chat, json!({"project_membership": membership}))?;
        // An older Hermes may ignore what it doesn't know.
        let is_known = |answer: Value| answer.get("project_id").map(drop).ok_or_else(|| "not_found".into());
        Ok(answer.and_then(is_known))
    }

    fn change(
        &self,
        profile: &ProfileId,
        chat: &ChatId,
        change: Value,
    ) -> Result<Result<Value, String>, ureq::Error> {
        self.change_if(profile, chat, change, || Ok(true))
    }

    /// Changes a chat unless `check` finds news in it. What a turn from an app adds between the check and the change
    /// makes a new version, so the change is refused. Messages from a messenger or the command line don't, and one that
    /// comes in these few milliseconds is missed.
    fn change_if(
        &self,
        profile: &ProfileId,
        chat: &ChatId,
        change: Value,
        check: impl Fn() -> Result<bool, ureq::Error>,
    ) -> Result<Result<Value, String>, ureq::Error> {
        let mut tries = 0;
        loop {
            let version = match self.version(profile, chat)? {
                Ok(version) => version,
                Err(refusal) => return Ok(Err(refusal)),
            };
            if !check()? {
                return Ok(Err(HAS_NEWS.into()));
            }
            tries += 1;
            match self.change_at(profile, chat, change.clone(), &version)? {
                // The chat changed meanwhile, which doesn't matter here.
                Err(refusal) if is_outdated(&refusal) && tries < 3 => {}
                outcome => return Ok(outcome),
            }
        }
    }

    /// Changes a chat once, if it is still as it was at `version`.
    fn change_at(
        &self,
        profile: &ProfileId,
        chat: &ChatId,
        mut change: Value,
        version: &Version,
    ) -> Result<Result<Value, String>, ureq::Error> {
        change["profile"] = (**profile).into();
        change["request_id"] = version.request.as_str().into();
        change["expected_revision"] = version.revision.into();
        if let Some(generation) = version.generation {
            change["expected_generation"] = generation.into();
        }
        let request = self.agent.patch(chat_url(&self.url, chat));
        outcome(request.config().http_status_as_error(false).build().send_json(change)?)
    }

    /// Deletes a chat for good. It is refused if the chat changes at the same time.
    pub fn delete(&self, profile: &ProfileId, chat: &ChatId) -> Result<Change, ureq::Error> {
        let version = match self.version(profile, chat)? {
            Ok(version) => version,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let mut request = self
            .agent
            .delete(chat_url(&self.url, chat))
            .query("profile", &**profile)
            .query("request_id", &version.request)
            .query("expected_revision", version.revision.to_string());
        if let Some(generation) = version.generation {
            request = request.query("expected_generation", generation.to_string());
        }
        let answer = request.config().http_status_as_error(false).build().call()?;
        Ok(outcome(answer)?.map(drop))
    }

    /// Sends a request once, and returns the status with the answer, which is empty if it can't be read. An ended
    /// login stays an error.
    pub fn send(&self, request: &Request) -> Result<(u16, Value), ureq::Error> {
        let url = format!("{}{}", self.url, request.path);
        let builder = http::Request::builder().method(request.method.clone()).uri(url);
        let mut answer = match &request.body {
            Some(body) => {
                let builder = builder.header("content-type", "application/json");
                self.run(builder.body(body.to_string())?, request.patience)?
            }
            None => self.run(builder.body(())?, request.patience)?,
        };
        match answer.status().as_u16() {
            401 => Err(ureq::Error::StatusCode(401)),
            status => {
                let body = answer.body_mut().read_to_string()?;
                Ok((status, serde_json::from_str(&body).unwrap_or_default()))
            }
        }
    }

    fn run(
        &self,
        request: http::Request<impl AsSendBody>,
        patience: Option<Duration>,
    ) -> Result<Response<Body>, ureq::Error> {
        let mut config = self.agent.configure_request(request).http_status_as_error(false);
        if let Some(patience) = patience {
            config = config.timeout_global(Some(patience)).timeout_connect(Some(Duration::from_secs(30)));
        }
        self.agent.run(config.build())
    }

    /// The version of a chat that a change is for.
    pub fn version(
        &self,
        profile: &ProfileId,
        chat: &ChatId,
    ) -> Result<Result<Version, String>, ureq::Error> {
        let url = format!("{}/mutation-snapshot", chat_url(&self.url, chat));
        let request = self.agent.get(url).query("profile", &**profile);
        let answer = outcome(request.config().http_status_as_error(false).build().call()?)?;
        Ok(answer.and_then(|answer| {
            let revision = answer["runtime_revision"].as_u64().filter(|_| answer["exists"] == true);
            Ok(Version {
                request: uuid::Uuid::new_v4().to_string(),
                revision: revision.ok_or("not_found")?,
                generation: answer["runtime_generation"].as_u64(),
            })
        }))
    }

    /// Reads a file of the machine that a message of `chat` names.
    pub fn download(
        &self,
        profile: &ProfileId,
        chat: &ChatId,
        path: &str,
        max_size: u64,
        output: &mut impl Write,
    ) -> Result<(), ureq::Error> {
        let mut answer = self
            .agent
            .get(format!("{}/api/fs/download", self.url))
            .query("path", path)
            .query("profile", &**profile)
            .query("session_id", &**chat)
            .config()
            .timeout_global(Some(TRANSFER_TIMEOUT))
            .build()
            .call()?;
        io::copy(&mut answer.body_mut().with_config().limit(max_size).reader(), output)?;
        Ok(())
    }

    /// Reads a file of any size, as long as something comes. An error inside is one of the file, and not of
    /// the way to Hermes.
    pub fn download_file(
        &self,
        profile: &ProfileId,
        chat: &ChatId,
        path: &str,
        transfer: &Transfer,
        output: &mut impl Write,
    ) -> Result<Result<()>, ureq::Error> {
        let mut answer = self
            .agent
            .get(format!("{}/api/fs/download", self.url))
            .query("path", path)
            .query("profile", &**profile)
            .query("session_id", &**chat)
            // The size of a file that something on the way makes smaller says nothing.
            .header("Accept-Encoding", "identity")
            .config()
            .timeout_global(None)
            .timeout_connect(Some(READ_TIMEOUT))
            .timeout_per_read(Some(READ_TIMEOUT))
            .build()
            .call()?;
        // Hermes doesn't know the size if the file is on another machine.
        let total = answer.body().content_length();
        Ok(transfer.copy(total, &mut answer.body_mut().with_config().limit(u64::MAX).reader(), output))
    }

    /// Stores an image for a message.
    pub fn upload_image(
        &self,
        profile: &ProfileId,
        name: &str,
        data_url: &str,
    ) -> Result<Upload, ureq::Error> {
        self.agent
            .post(format!("{}/api/chat/image-upload", self.url))
            .query("profile", &**profile)
            .config()
            .timeout_global(Some(TRANSFER_TIMEOUT))
            .build()
            .send_json(json!({"data_url": data_url, "filename": name}))?
            .body_mut()
            .read_json()
    }

    /// An address for one live connection. It holds a ticket that works once and for 30 seconds.
    pub fn socket_url(&self) -> Result<String, ureq::Error> {
        #[derive(Deserialize)]
        struct Ticket {
            ticket: String,
        }
        let url = format!("{}/api/auth/ws-ticket", self.url);
        let answer: Ticket = self.agent.post(url).send_empty()?.body_mut().read_json()?;
        // `http` becomes `ws`, and `https` becomes `wss`.
        Ok(format!("{}/api/ws?ticket={}", self.url.replacen("http", "ws", 1), answer.ticket))
    }

    /// The address of the terminals, and a ticket for connecting to it once within 30 seconds. There is none if this
    /// Hermes has no terminals.
    pub fn terminal_ticket(&self) -> Result<Option<(String, String)>, ureq::Error> {
        #[derive(Deserialize)]
        struct Ticket {
            ticket: String,
        }
        let url = format!("{}/api/webapp/socket-ticket?socket=host-terminal", self.url);
        let mut answer = match self.agent.post(url).send_empty() {
            Err(ureq::Error::StatusCode(404)) => return Ok(None),
            answer => answer?,
        };
        let answer: Ticket = answer.body_mut().read_json()?;
        let address = format!("{}/api/host-terminal", self.url.replacen("http", "ws", 1));
        Ok(Some((address, answer.ticket)))
    }

    /// The same for what happens on a kanban board. A ticket for a terminal isn't taken there. There is none if this
    /// Hermes gives no tickets for that, which the older ones call an unknown socket.
    pub fn kanban_ticket(&self) -> Result<Option<(String, String)>, ureq::Error> {
        #[derive(Deserialize)]
        struct Ticket {
            ticket: String,
        }
        let url = format!("{}/api/webapp/socket-ticket?socket=plugin&plugin=kanban", self.url);
        let mut answer = match self.agent.post(url).send_empty() {
            Err(ureq::Error::StatusCode(400 | 403 | 404)) => return Ok(None),
            answer => answer?,
        };
        let answer: Ticket = answer.body_mut().read_json()?;
        let address = format!("{}/api/plugins/kanban/events", self.url.replacen("http", "ws", 1));
        Ok(Some((address, answer.ticket)))
    }
}

/// The login of one machine, which clones share. It signs in when it has to.
#[derive(Clone)]
pub struct Session(Arc<Mutex<State>>, [Aside; 7]);

struct State {
    config: Config,
    client: Option<Client>,
    /// Counts the logins, to tell an ended one from the one that already replaced it.
    count: usize,
    /// Why signing in can't work until the user changes something. Trying again on its own would only
    /// lock the account.
    refusal: Option<String>,
}

/// Two sessions are equal if they share one login.
impl PartialEq for Session {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Session {
    /// `client` is there if the app signed in with this config already.
    pub fn new(config: Config, client: Option<Client>) -> Self {
        Self(Arc::new(Mutex::new(State { config, client, count: 0, refusal: None })), Default::default())
    }

    /// Runs `call`, and once more after a new login if the session has ended.
    pub fn run<T>(&self, call: impl Fn(&Client) -> Result<T, ureq::Error>) -> Result<T> {
        let (client, count) = self.client(None)?;
        let result = match call(&client) {
            Err(ureq::Error::StatusCode(401)) => call(&self.client(Some(count))?.0),
            other => other,
        };
        result.map_err(|error| anyhow!("Can't reach Hermes: {error}"))
    }

    /// Does `work` in the threads that this machine has for questions that can take long.
    pub fn aside<T: Send + 'static>(
        &self,
        about: About,
        work: impl FnOnce(&Self) -> T + Send + 'static,
    ) -> oneshot::Receiver<T> {
        let session = self.clone();
        self.1[about as usize].run(move || work(&session))
    }

    /// Like `run`, for a request that the gateway may refuse because of the file.
    pub fn run_on_file<T>(&self, call: impl Fn(&Client) -> Result<T, ureq::Error>) -> Result<T> {
        self.run(|client| match call(client) {
            Err(ureq::Error::StatusCode(code)) if code != 401 => Ok(Err(anyhow!(match code {
                403 => "Hermes doesn't hand out files from this folder.".to_owned(),
                404 => "Hermes doesn't have this file any more.".to_owned(),
                413 => "The file is too large for Hermes.".to_owned(),
                400 | 415 => "Hermes can't use this file.".to_owned(),
                _ => format!("Hermes failed with the error {code}."),
            }))),
            other => other.map(Ok),
        })?
    }

    /// Lets a refused login be tried again. While the app signs in, this waits for that, which can take as long as a
    /// request. So it never happens on the UI thread, like all else that needs the lock.
    pub fn retry(&self, cx: &App) -> Task<()> {
        let session = self.clone();
        cx.background_executor().spawn(async move { session.lock().refusal = None })
    }

    /// A client from another login than the one that has `ended`.
    fn client(&self, ended: Option<usize>) -> Result<(Client, usize)> {
        let mut login = self.lock();
        if let Some(refusal) = &login.refusal {
            return Err(Refusal(refusal.clone()).into());
        }
        if let Some(client) = &login.client
            && ended != Some(login.count)
        {
            return Ok((client.clone(), login.count));
        }
        login.client = None;
        match Client::sign_in(&login.config) {
            Ok(client) => {
                login.count += 1;
                login.client = Some(client.clone());
                Ok((client, login.count))
            }
            Err(SignInError::Refused(error)) => {
                login.refusal = Some(error.to_string());
                Err(Refusal(error.to_string()).into())
            }
            Err(SignInError::Failed(error)) => Err(error),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Why a session can't sign in until the user changes something.
#[derive(Debug)]
pub struct Refusal(String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

#[derive(Debug)]
pub enum SignInError {
    /// It can't work until the user changes something.
    Refused(anyhow::Error),
    Failed(anyhow::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read},
        net::TcpListener,
        thread,
    };

    fn chat(json: &str) -> Chat {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn title_falls_back_to_the_preview() {
        assert_eq!(chat(r#"{"id":"1","title":"A\n b","preview":"p"}"#).title(), "A b");
        assert_eq!(chat(r#"{"id":"1","title":"  ","preview":"p"}"#).title(), "p");
        assert_eq!(chat(r#"{"id":"1","title":null}"#).title(), "Untitled");
        assert_eq!(chat(r#"{"id":"1","preview":"@image:/a/b.png\n\nHi you"}"#).title(), "b.png Hi you");
        assert_eq!(chat(r#"{"id":"1","preview":"[User message] Hi you"}"#).title(), "[User message] Hi you");
        let added = r#"{"id":"1","preview":"[Internal notification, not user input] [IMPORTANT: 2 back..."}"#;
        assert_eq!(chat(added).title(), "Untitled");
    }

    #[test]
    fn the_archive_has_the_results_that_the_user_archived() {
        let is_in_archive =
            |more: &str| chat(&format!(r#"{{"id":"1","archived":true{more}}}"#)).is_in_archive();
        assert!(is_in_archive("") && is_in_archive(r#","source":"gui","auto_archived":1"#));
        assert!(is_in_archive(r#","source":"cron","auto_archived":0"#));
        assert!(!is_in_archive(r#","source":"cron","auto_archived":1"#));
        assert!(!is_in_archive(r#","source":"cron""#), "Hermes doesn't say who did it");
        let hidden = HIDDEN_SOURCES.split(',').filter(|source| *source != "cron").collect::<Vec<_>>();
        assert_eq!(hidden.join(","), HIDDEN_IN_ARCHIVE);
    }

    #[test]
    fn reads_what_a_search_finds() {
        let hit =
            r#"{"id":"1","title":"A","snippet":">>>b<<<","profile":"work","archived":true,"role":"user"}"#;
        let hit: Hit = serde_json::from_str(hit).unwrap();
        assert_eq!((hit.chat.title().as_str(), &*hit.chat.profile(), hit.chat.archived), ("A", "work", true));
        assert_eq!(hit.snippet.as_deref(), Some(">>>b<<<"));
    }

    #[test]
    fn an_id_stays_one_part_of_the_address() {
        assert_eq!(chat_url("https://h", &"2026_a-1".into()), "https://h/api/sessions/2026_a-1");
        assert_eq!(chat_url("https://h", &"../é?x#y".into()), "https://h/api/sessions/..%2F%C3%A9%3Fx%23y");
    }

    #[test]
    fn reads_why_a_change_is_refused() {
        let answer = |status: u16, body: &str| {
            outcome(Response::builder().status(status).body(Body::builder().data(body.to_owned())).unwrap())
        };
        assert_eq!(answer(200, r#"{"ok":true}"#).unwrap(), Ok(json!({"ok": true})));
        assert_eq!(answer(409, r#"{"detail":"session_busy"}"#).unwrap(), Err("session_busy".into()));
        assert_eq!(answer(502, "<html>").unwrap(), Err("error 502".into()));
        // The app signs in again.
        assert!(matches!(answer(401, "{}"), Err(ureq::Error::StatusCode(401))));
    }

    #[test]
    fn update_time_falls_back_to_the_start() {
        assert_eq!(chat(r#"{"id":"1","last_active":20.5,"started_at":10}"#).updated_at(), Some(20.5));
        assert_eq!(chat(r#"{"id":"1","last_active":null,"started_at":10}"#).updated_at(), Some(10.));
        assert_eq!(chat(r#"{"id":"1"}"#).updated_at(), None);
    }

    /// The gateway names its cookies like this over HTTPS.
    #[test]
    fn keeps_the_gateways_secure_cookies() {
        let agent = Agent::new_with_defaults();
        let uri: Uri = "https://hermes.example/auth/password-login".parse().unwrap();
        let text = "__Host-hermes_session_at=abc; HttpOnly; Path=/; SameSite=lax; Secure";
        let mut jar = agent.cookie_jar_lock();
        jar.insert(ureq::Cookie::parse(text, &uri).unwrap(), &uri).unwrap();
        assert!(jar.get("hermes.example", "/", "__Host-hermes_session_at").is_some());
    }

    /// A gateway of 501 chats, whose second page repeats a pinned one.
    #[test]
    fn signs_in_and_reads_every_page() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let mut requests = Vec::new();
            while requests.len() < 3 {
                let mut stream = listener.accept().unwrap().0;
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    assert_ne!(reader.read_line(&mut head).unwrap(), 0);
                }
                let length = head
                    .lines()
                    .find_map(|line| line.to_lowercase().strip_prefix("content-length:")?.trim().parse().ok())
                    .unwrap_or(0);
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let row = |id: usize| format!(r#"{{"id":"{id}","title":"T{id}","profile":"work"}}"#);
                let rows: Vec<_> = match requests.len() {
                    0 => vec![],
                    1 => (0..500).map(row).collect(),
                    _ => vec![row(0), row(500)],
                };
                let answer = format!(r#"{{"sessions":[{}],"total":501,"errors":[]}}"#, rows.join(","));
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nSet-Cookie: s=1; Path=/\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{answer}",
                    answer.len()
                )
                .unwrap();
                requests.push(head + &String::from_utf8(body).unwrap());
            }
            requests
        });
        let config = Config { url, username: "admin".into(), password: "secret".into() };
        let list = Client::sign_in(&config).unwrap().chats().unwrap();
        assert_eq!(list.chats.len(), 501);
        assert_eq!(list.chats[500].title(), "T500");
        assert_eq!(list.chats[0].profile(), "work".into());

        let requests = server.join().unwrap();
        assert!(requests[0].starts_with("POST /auth/password-login"));
        let login: serde_json::Value =
            serde_json::from_str(requests[0].split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(
            login,
            serde_json::json!({"provider": "basic", "username": "admin", "password": "secret"})
        );
        assert!(requests[1].contains("offset=0") && requests[1].to_lowercase().contains("cookie: s=1"));
        assert!(requests[2].contains("offset=500"));
    }

    /// A gateway that gives these answers one after another, and then returns the requests.
    fn gateway(answers: Vec<(u16, Value)>) -> (Client, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let answer = |(status, answer): (u16, Value)| {
                let mut stream = listener.accept().unwrap().0;
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    assert_ne!(reader.read_line(&mut head).unwrap(), 0);
                }
                let length = head.lines().find_map(|line| {
                    line.to_lowercase().strip_prefix("content-length:")?.trim().parse().ok()
                });
                let mut body = vec![0; length.unwrap_or(0)];
                reader.read_exact(&mut body).unwrap();
                let answer = answer.to_string();
                let length = answer.len();
                write!(
                    stream,
                    "HTTP/1.1 {status} -\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n{answer}"
                )
                .unwrap();
                head + &String::from_utf8(body).unwrap()
            };
            answers.into_iter().map(answer).collect()
        });
        (Client { agent: Agent::new_with_defaults(), url }, server)
    }

    fn snapshot(revision: u64) -> (u16, Value) {
        (200, json!({"exists": true, "runtime_revision": revision, "runtime_generation": 1}))
    }

    fn details(updated_at: f64, read_at: f64) -> (u16, Value) {
        (200, json!({"last_active": updated_at, "last_read_at": read_at, "unread": updated_at > read_at}))
    }

    #[test]
    fn does_not_mark_what_the_user_has_not_seen() {
        // Something happened after the last list, or somebody marked the chat as unread.
        for (now, was_unread) in
            [(details(20., 5.), false), (details(20., 0.), true), (details(10., 0.), false)]
        {
            let (client, server) = gateway(vec![snapshot(3), now]);
            assert_eq!(
                client.mark_read(&"p".into(), &"a".into(), 10., was_unread).unwrap(),
                Err(HAS_NEWS.into())
            );
            let requests = server.join().unwrap();
            // What changes after the first answer is refused, so the order matters.
            assert!(requests[0].starts_with("GET /api/sessions/a/mutation-snapshot"));
            assert!(requests[1].starts_with("GET /api/sessions/a?"));
        }
    }

    #[test]
    fn a_task_is_read_or_hermes_says_why_not() {
        let id = "t_1/a".into();
        let task = json!({"task": {"id": "t_1/a"}});
        let (client, server) = gateway(vec![(200, task.clone())]);
        assert_eq!(client.task(&id, "my board").unwrap(), Ok(task));
        let requests = server.join().unwrap();
        assert!(requests[0].starts_with("GET /api/plugins/kanban/tasks/t_1%2Fa?board=my%20board "));
        let read = |status| {
            let (client, server) = gateway(vec![(status, json!({"detail": "No"}))]);
            let answer = client.task(&id, "default");
            server.join().unwrap();
            answer
        };
        // It is gone, or this Hermes has no board, or that is turned off.
        assert_eq!(read(404).unwrap(), Err(NO_TASK.into()));
        assert_eq!(read(403).unwrap(), Err(NO_TASK.into()));
        assert!(read(500).unwrap().unwrap_err().contains("500"));
        // The app has to sign in again.
        assert!(matches!(read(401), Err(ureq::Error::StatusCode(401))));
    }

    #[test]
    fn a_chat_is_gone_only_if_hermes_says_so() {
        let chat = "a/1".into();
        let path = json!({"requested_session_id": "a/1", "session_id": "c", "path": ["a/1", "b", "c"]});
        let (client, server) = gateway(vec![(200, path)]);
        assert_eq!(
            client.lineage(&"p".into(), &chat).unwrap(),
            Some(vec!["a/1".into(), "b".into(), "c".into()])
        );
        let requests = server.join().unwrap();
        assert!(
            requests[0].starts_with("GET /api/sessions/a%2F1/latest-descendant?profile=p "),
            "{requests:?}"
        );
        let read = |status, detail| {
            let (client, server) = gateway(vec![(status, json!({"detail": detail}))]);
            let answer = client.lineage(&"p".into(), &chat);
            server.join().unwrap();
            answer
        };
        assert_eq!(read(404, NO_CHAT).unwrap(), None);
        // This Hermes doesn't know the question, or can't answer it now.
        for (status, detail) in [(404, "Not Found"), (500, "It broke"), (401, "Unauthorized")] {
            assert!(read(status, detail).is_err());
        }
    }

    #[test]
    fn a_ticket_for_the_kanban_board_is_for_nothing_else() {
        let (client, server) = gateway(vec![(200, json!({"ticket": "once"}))]);
        let (address, ticket) = client.kanban_ticket().unwrap().unwrap();
        assert!(address.starts_with("ws://") && address.ends_with("/api/plugins/kanban/events"));
        assert_eq!(ticket, "once");
        let requests = server.join().unwrap();
        assert!(
            requests[0].starts_with("POST /api/webapp/socket-ticket?socket=plugin&plugin=kanban "),
            "{requests:?}"
        );
        let refused = |status| {
            let (client, server) = gateway(vec![(status, json!({"detail": "No"}))]);
            let ticket = client.kanban_ticket();
            server.join().unwrap();
            ticket
        };
        // It gives none for that, and then the board is asked from time to time.
        for status in [400, 403, 404] {
            assert_eq!(refused(status).unwrap(), None);
        }
        // The app has to sign in again, or to try again later.
        assert!(refused(401).is_err() && refused(500).is_err());
    }

    #[test]
    fn never_marks_a_chat_as_unread_that_the_user_read() {
        // It isn't in the list any more, so nobody knows what the user saw.
        let client = Client { agent: Agent::new_with_defaults(), url: "http://127.0.0.1:9".into() };
        assert!(matches!(client.mark(&"p".into(), &"a".into(), false, None), Ok(Err(_))));
    }

    #[test]
    fn looks_again_if_a_chat_changes_while_it_is_marked() {
        let conflict = (409, json!({"detail": "revision_conflict"}));
        let answers = vec![snapshot(3), details(10., 5.), conflict.clone(), snapshot(4), details(20., 5.)];
        let (client, server) = gateway(answers);
        assert_eq!(client.mark_read(&"p".into(), &"a".into(), 10., false).unwrap(), Err(HAS_NEWS.into()));
        let requests = server.join().unwrap();
        assert!(requests[2].starts_with("PATCH ") && requests[2].contains(r#""expected_revision": 3"#));

        // Something else changed.
        let done = (200, json!({"ok": true, "unread": false}));
        let answers = vec![snapshot(3), details(10., 0.), conflict, snapshot(4), details(10., 0.), done];
        let (client, server) = gateway(answers);
        assert_eq!(client.mark_read(&"p".into(), &"a".into(), 10., true).unwrap(), Ok(()));
        assert!(server.join().unwrap()[5].contains(r#""expected_revision": 4"#));
    }
}
