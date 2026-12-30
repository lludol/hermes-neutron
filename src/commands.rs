//! What a text that begins with a `/` means: a command that the app or Hermes runs, the call of a skill, a mistake, or
//! only a message. The names are those that Hermes has for a chat, and the rules are in `docs/agents/commands.md`.

use crate::transcript::one_line;
use serde_json::Value;
use std::{collections::HashMap, ops::Range};

/// What the app does itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Own {
    NewChat,
    Stop,
    Model,
    Title,
    Compress,
    Context,
    Usage,
    /// Asks something on the side, once.
    Aside,
    /// Only opens the form.
    Goal,
    Loop,
}

/// Who runs a command, and what comes of it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    App(Own),
    /// Hermes runs it, and says something. Some of these don't run during a turn.
    Hermes {
        while_working: bool,
    },
    /// The user has set it up, and Hermes runs it in a shell.
    Shell,
    /// Hermes makes a message of it, which starts a turn.
    Message {
        while_working: bool,
    },
}

/// What can come after the name.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Words {
    None,
    Any,
    One(&'static [&'static str]),
}

struct Known {
    name: &'static str,
    about: &'static str,
    way: Way,
    words: Words,
}

/// The built-in commands that work here, in the order of the list. All others are left out.
#[rustfmt::skip]
const KNOWN: [Known; 18] = [
    app("new", "Start a new chat", Own::NewChat, Words::None),
    app("stop", "Stop what Hermes does now", Own::Stop, Words::None),
    app("btw", "Ask something about this chat on the side, which uses your plan", Own::Aside, Words::Any),
    app("model", "Choose the model of this chat", Own::Model, Words::None),
    app("title", "Rename this chat", Own::Title, Words::Any),
    app("compress", "Sum up the older messages, which uses your plan", Own::Compress, Words::None),
    app("context", "Show what fills the context", Own::Context, Words::None),
    app("usage", "Open the page of the usage", Own::Usage, Words::None),
    app("goal", "Set a goal that Hermes works on until it is done", Own::Goal, Words::Any),
    app("loop", "Have Hermes do the same again and again", Own::Loop, Words::Any),
    hermes("status", "Show the state of this chat", true, Words::None),
    hermes("diff", "Show the git changes in the folder of this chat", false, Words::One(&["staged", "all", "session"])),
    hermes("reasoning", "Choose how much the model thinks in this chat", false, Words::One(&[
        "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
    ])),
    hermes("review", "Let a subagent review the work, which uses your plan", false, Words::Any),
    hermes("version", "Show the version of Hermes", true, Words::None),
    prompt("plan", "Let Hermes write a plan, and do nothing else yet"),
    prompt("learn", "Let Hermes make a skill of what you describe"),
    prompt("init", "Let Hermes write the AGENTS.md of the project"),
];

const fn app(name: &'static str, about: &'static str, own: Own, words: Words) -> Known {
    Known { name, about, way: Way::App(own), words }
}

const fn hermes(name: &'static str, about: &'static str, while_working: bool, words: Words) -> Known {
    Known { name, about, way: Way::Hermes { while_working }, words }
}

const fn prompt(name: &'static str, about: &'static str) -> Known {
    Known { name, about, way: Way::Message { while_working: false }, words: Words::Any }
}

/// What to do instead of a command that the app leaves out.
const INSTEAD: [(&str, &str); 7] = [
    ("queue", "Send the message without it. It waits until Hermes is done."),
    ("steer", "Send the message without it, and then push it with its arrow."),
    ("retry", "The last message has a button for that."),
    ("undo", "The last message has a button to change it."),
    ("approve", "Answer on the card above the message box."),
    ("deny", "Answer on the card above the message box."),
    ("help", "Type / to see the commands."),
];

/// Hermes runs each message that begins with a slash, or says that it doesn't know the command. So one can't go out as it
/// is.
const AS_MESSAGE: &str = "To send this as a message, begin it with another word.";

/// A command that works in the chat.
#[derive(Clone, Debug, PartialEq)]
struct Command {
    /// Without the slash.
    name: String,
    about: String,
    way: Way,
    words: Words,
}

/// The commands of Hermes in a chat.
#[derive(Debug, Default)]
pub struct Catalog {
    commands: Vec<Command>,
    /// Those that don't work here, with what Hermes says about an old one.
    others: HashMap<String, String>,
    /// Other names, and what they stand for.
    aliases: HashMap<String, String>,
}

/// What the chat does now.
#[derive(Clone, Copy, Default)]
pub struct Now {
    /// Hermes doesn't have the chat yet.
    pub is_new: bool,
    /// It is the one chat of an agent.
    pub is_permanent: bool,
    pub is_working: bool,
    /// Hermes answers questions on the side here.
    pub has_side: bool,
    /// The chat can have a goal or a loop.
    pub has_goals: bool,
}

/// What to do with a text that the user sends.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// It is a message like any other.
    Message,
    /// The app does it, with these words.
    App(Own, String),
    /// Hermes runs it, and says something.
    Run(Run),
    /// Hermes makes a message of it.
    Prompt(String),
    /// It can't be done, for this reason, and is never sent.
    Refuse(String),
}

/// A command that Hermes runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    /// What the user wrote, with the name as Hermes has it.
    pub text: String,
    /// It says what a terminal would show.
    pub is_shell: bool,
}

/// What the user can choose in the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// What the row says, which is also what it writes, without a space at its end.
    pub text: String,
    pub about: String,
    /// More can come after it, so that the cursor goes there.
    takes_more: bool,
}

/// What the user types of a command, where the cursor is.
#[derive(Clone, Debug, PartialEq)]
pub struct Typed {
    /// The command whose words are typed. Without one, it is the name.
    pub command: Option<String>,
    /// The letters before the cursor.
    start: String,
    /// The place of the whole word.
    word: Range<usize>,
}

/// The name of a command and what comes after it, if Hermes would take the text for one. A path isn't. Hermes looks for
/// it only before an `@`.
pub fn split(text: &str) -> Option<(&str, &str)> {
    let text = text.strip_prefix('/')?;
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let (name, words) = text.split_at(end);
    let own = name.split('@').next().unwrap_or_default();
    (!own.is_empty() && !own.contains('/')).then(|| (name, words.trim()))
}

/// Why a text can't go out as a message: Hermes would run it. It looks for the command as `MessageEvent.get_command`
/// does in all versions of Hermes, which is behind the lines that name files.
pub fn why_no_message(text: &str) -> Option<String> {
    let mut rest = text.trim_start();
    while let Some(after) = after_file(rest) {
        rest = after;
    }
    let (name, _) = split(rest.trim_start())?;
    Some(format!("Hermes would take this for the command /{name}. {AS_MESSAGE}"))
}

/// What comes after the first line, if that only names a file.
fn after_file(text: &str) -> Option<&str> {
    let (line, rest) = text.split_once('\n').unwrap_or((text, ""));
    let is_file = ["@image:", "@file:", "@url:"].iter().any(|lead| {
        line.split_at_checked(lead.len())
            .is_some_and(|(it, path)| it.eq_ignore_ascii_case(lead) && !path.is_empty())
    });
    is_file.then_some(rest)
}

/// What is typed at the cursor, if it is the name of a command or its first word.
pub fn typed(text: &str, cursor: usize) -> Option<Typed> {
    let (before, after) = text.split_at_checked(cursor)?;
    let rest = after.find(char::is_whitespace).unwrap_or(after.len());
    let end = cursor + rest;
    let name = before.strip_prefix('/')?;
    let typed = |command: Option<&str>, start: &str| {
        let is_path = start.contains('/') || after[..rest].contains('/');
        let word = cursor - start.len()..end;
        (!is_path).then(|| Typed { command: command.map(str::to_owned), start: start.to_owned(), word })
    };
    let Some(space) = name.find(char::is_whitespace) else { return typed(None, name) };
    let (name, words) = name.split_at(space);
    let word = words.trim_start_matches(' ');
    let is_last = after[rest..].trim().is_empty() && !word.contains(char::is_whitespace);
    if name.is_empty() || name.contains('/') || !is_last { None } else { typed(Some(name), word) }
}

/// The name as Hermes compares it.
fn key(name: &str) -> String {
    name.trim_start_matches('/').to_lowercase().replace('_', "-")
}

/// Whether the app can do it before Hermes has the chat.
fn works_in_new(own: Own) -> bool {
    matches!(own, Own::NewChat | Own::Model | Own::Usage)
}

impl Catalog {
    pub fn parse(answer: &Value) -> Self {
        let pairs = |value: &Value| {
            let pairs = value.as_array().into_iter().flatten();
            let pair = |pair: &Value| {
                Some((pair[0].as_str()?.to_owned(), pair[1].as_str().unwrap_or_default().to_owned()))
            };
            pairs.filter_map(pair).collect::<Vec<_>>()
        };
        let meta = answer["commands"].as_object();
        // Only a command of Hermes itself says this.
        let runs = |name: &str| meta?.get(&format!("/{name}"))?["slash_exec"].as_bool();
        let is_shown = |known: &&Known| matches!(known.way, Way::App(_)) || runs(known.name) == Some(true);
        let command = |known: &Known| Command {
            name: known.name.into(),
            about: known.about.into(),
            way: known.way,
            words: known.words,
        };
        let mut commands = KNOWN.iter().filter(is_shown).map(command).collect::<Vec<_>>();
        let mut add = |name: &str, about: &str, way: Way| {
            let name = name.trim_start_matches('/');
            // A name of Hermes itself always means that.
            let is_taken = runs(name).is_some() || commands.iter().any(|it| it.name == name);
            if !name.is_empty() && !name.contains(|it: char| it == '/' || it.is_whitespace()) && !is_taken {
                let about = one_line(about);
                commands.push(Command { name: name.into(), about, way, words: Words::Any });
            }
        };
        let categories = answer["categories"].as_array().map(Vec::as_slice).unwrap_or_default();
        for (title, way) in
            [("User commands", Way::Shell), ("Plugin commands", Way::Hermes { while_working: true })]
        {
            for category in categories.iter().filter(|it| it["name"] == title) {
                pairs(&category["pairs"]).iter().for_each(|(name, about)| add(name, about, way));
            }
        }
        let all = pairs(&answer["pairs"]);
        let skills = answer["skills"].as_object();
        for (name, about) in all.iter().filter(|(name, _)| skills.is_some_and(|it| it.contains_key(name))) {
            add(name, about, Way::Message { while_working: true });
        }
        let is_here = |name: &str| commands.iter().any(|it| key(&it.name) == key(name));
        let names = all.iter().map(|(name, _)| name).chain(meta.into_iter().flat_map(|it| it.keys()));
        let mut others = names.map(|name| (key(name), String::new())).collect::<HashMap<_, _>>();
        let retired = answer["retired"].as_object().into_iter().flatten();
        others.extend(retired.map(|(name, note)| (key(name), one_line(note.as_str().unwrap_or_default()))));
        others.retain(|name, _| !is_here(name));
        let canon = answer["canon"].as_object().into_iter().flatten();
        let canon = canon.filter_map(|(alias, name)| Some((key(alias), key(name.as_str()?))));
        // In a terminal, this one also clears the screen.
        let mut aliases = canon.chain([("clear".into(), "new".into())]).collect::<HashMap<_, _>>();
        aliases.retain(|alias, _| !is_here(alias));
        others.retain(|name, _| !aliases.get(name).is_some_and(|it| is_here(it)));
        Self { commands, others, aliases }
    }

    fn find(&self, name: &str) -> Option<&Command> {
        let like = |name: &str| self.commands.iter().find(|it| key(&it.name) == key(name));
        let same = self.commands.iter().find(|it| it.name == name);
        same.or_else(|| like(name)).or_else(|| like(self.aliases.get(&key(name))?))
    }

    /// Whether the word that is typed is the whole name of a command, also of one that doesn't work here.
    pub fn is_name(&self, text: &str, typed: &Typed) -> bool {
        let name = text.get(typed.word.clone()).filter(|_| typed.command.is_none()).unwrap_or_default();
        let has = |names: &HashMap<_, _>| names.contains_key(&key(name));
        !name.is_empty() && (self.find(name).is_some() || has(&self.others) || has(&self.aliases))
    }

    /// What to do with a text that the user sends.
    pub fn verdict(&self, text: &str, now: Now) -> Verdict {
        let Some((name, words)) = split(text) else { return Verdict::Message };
        let Some(command) = self.find(name) else { return Verdict::Refuse(self.not_here(name)) };
        let name = &command.name;
        match command.words {
            Words::None if !words.is_empty() => {
                return Verdict::Refuse(format!("/{name} takes no words after it. {AS_MESSAGE}"));
            }
            Words::One(choices) if !words.is_empty() && !choices.contains(&words) => {
                let choices = choices.join(", ");
                return Verdict::Refuse(format!("/{name} takes one of these: {choices}. {AS_MESSAGE}"));
            }
            _ => {}
        }
        let needs_chat = match command.way {
            Way::App(own) => !works_in_new(own),
            Way::Hermes { .. } | Way::Shell => true,
            Way::Message { .. } => false,
        };
        if needs_chat && now.is_new {
            return Verdict::Refuse(format!("/{name} works once the chat has a first message."));
        }
        let waits = matches!(
            command.way,
            Way::Hermes { while_working: false } | Way::Message { while_working: false }
        );
        if waits && now.is_working {
            return Verdict::Refuse(format!("Hermes is working. /{name} runs only once it is done."));
        }
        let typed = format!("/{name} {words}").trim_end().to_owned();
        match command.way {
            Way::App(own) => Verdict::App(own, words.to_owned()),
            Way::Hermes { .. } => Verdict::Run(Run { text: typed, is_shell: false }),
            Way::Shell => Verdict::Run(Run { text: typed, is_shell: true }),
            Way::Message { .. } => Verdict::Prompt(typed),
        }
    }

    /// What to say about a name that isn't a command of this app.
    fn not_here(&self, name: &str) -> String {
        let wanted = key(name);
        let wanted = self.aliases.get(&wanted).unwrap_or(&wanted);
        if let Some(note) = self.others.get(wanted) {
            let instead = INSTEAD.iter().find(|(name, _)| name == wanted).map(|(_, instead)| *instead);
            let more = instead.unwrap_or(note);
            return format!("/{name} doesn't work in this app. {more}").trim_end().to_owned();
        }
        let commands = self.commands.iter().map(|it| (key(&it.name), Some(&it.name)));
        let others = self.others.keys().map(|it| (it.clone(), None));
        let like = commands.chain(others).filter_map(|(key, name)| Some((distance(wanted, &key)?, name)));
        // One that works here is what the user more likely means.
        let like = like.min_by_key(|(distance, name)| (*distance, name.is_none()));
        let meant = match like {
            Some((_, Some(name))) => format!(" Did you mean /{name}?"),
            _ => String::new(),
        };
        format!("There is no command /{name}.{meant} {AS_MESSAGE}")
    }

    /// What the user can choose for what is typed: commands, and then skills. In a new chat, only what works there.
    pub fn choices(&self, typed: &Typed, now: Now) -> Vec<Choice> {
        let start = key(&typed.start);
        if let Some(name) = &typed.command {
            let command = self.find(name).filter(|_| !now.is_new);
            let words = match command.map(|it| it.words) {
                Some(Words::One(words)) => words,
                _ => return Vec::new(),
            };
            let words = words.iter().filter(|word| word.starts_with(&start));
            let choice =
                |word: &&str| Choice { text: (*word).into(), about: String::new(), takes_more: false };
            return words.map(choice).collect();
        }
        let is_skill = |it: &&Command| matches!(it.way, Way::Message { while_working: true });
        let works = |it: &&Command| match it.way {
            Way::App(Own::Title) if now.is_permanent => false,
            Way::App(Own::NewChat) if now.is_permanent => !now.is_new,
            Way::App(Own::Aside) => !now.is_new && now.has_side,
            Way::App(Own::Goal | Own::Loop) => !now.is_new && now.has_goals,
            Way::App(own) => !now.is_new || works_in_new(own),
            Way::Message { .. } => true,
            Way::Hermes { .. } | Way::Shell => !now.is_new,
        };
        let rank = |it: &&Command| {
            let name = key(&it.name);
            name.contains(&start).then(|| (name != start, is_skill(it), !name.starts_with(&start)))
        };
        let found = self.commands.iter().filter(works);
        let mut found = found.filter_map(|it| Some((rank(&it)?, it))).collect::<Vec<_>>();
        found.sort_by_key(|(rank, _)| *rank);
        let choice = |it: &Command| Choice {
            text: format!("/{}", it.name),
            about: match it.way {
                Way::App(Own::NewChat) if now.is_permanent => "Sum up this chat, which goes on".into(),
                _ => it.about.clone(),
            },
            takes_more: it.words == Words::Any,
        };
        found.into_iter().map(|(_, it)| choice(it)).collect()
    }
}

impl Choice {
    /// Whether it is there already, so that nothing is left to choose.
    pub fn is_written(&self, text: &str, typed: &Typed) -> bool {
        text.get(typed.word_with_slash()).is_some_and(|word| word == self.text)
    }

    /// What to replace, with what, and where the cursor is then.
    pub fn insertion(&self, text: &str, typed: &Typed) -> (Range<usize>, String, usize) {
        let mut range = typed.word_with_slash();
        let space = if self.takes_more { " " } else { "" };
        if self.takes_more && text[range.end..].starts_with(' ') {
            range.end += 1;
        }
        let new = format!("{}{space}", self.text);
        let cursor = range.start + new.len();
        (range, new, cursor)
    }
}

impl Typed {
    fn word_with_slash(&self) -> Range<usize> {
        self.word.start - usize::from(self.command.is_none())..self.word.end
    }
}

/// How many letters are different, if they are few enough for a mistake. The start of a name is near to it.
fn distance(typed: &str, name: &str) -> Option<usize> {
    let (typed, name) = (typed.chars().collect::<Vec<_>>(), name.chars().collect::<Vec<_>>());
    if typed.len() > 2 && name.starts_with(&typed) {
        return Some(1);
    }
    let most = match typed.len().min(name.len()) {
        0..=2 => return None,
        3..=4 => 1,
        _ => 2,
    };
    if typed.len().abs_diff(name.len()) > most {
        return None;
    }
    let mut rows = vec![(0..=name.len()).collect::<Vec<_>>()];
    for (index, letter) in typed.iter().enumerate() {
        let mut next = vec![index + 1];
        for (place, other) in name.iter().enumerate() {
            let changed = rows[index][place] + usize::from(letter != other);
            let mut least = changed.min(rows[index][place + 1] + 1).min(next[place] + 1);
            // Two letters in the wrong order are one mistake.
            if index > 0 && place > 0 && *letter == name[place - 1] && typed[index - 1] == *other {
                least = least.min(rows[index - 1][place - 1] + 1);
            }
            next.push(least);
        }
        rows.push(next);
    }
    rows.last()?.last().copied().filter(|count| *count <= most)
}

/// What a command says, as Markdown that shows each line on its own, as in a messenger. What comes from a shell keeps
/// its columns.
pub fn output(text: &str, is_shell: bool) -> String {
    let text = text.trim_matches('\n').trim_end();
    if is_shell {
        let longest = text.split(|it| it != '`').map(str::len).max().unwrap_or(0);
        let fence = "`".repeat(longest.max(2) + 1);
        return format!("{fence}\n{text}\n{fence}");
    }
    let mut is_code = false;
    let mut lines = Vec::new();
    for line in text.lines() {
        let is_fence = line.trim_start().starts_with("```");
        is_code ^= is_fence;
        // Two spaces at the end of a line keep the next one apart.
        let has_break = !is_code && !is_fence && !line.trim().is_empty();
        lines.push(if has_break { format!("{}  ", line.trim_end()) } else { line.to_owned() });
    }
    lines.join("\n").trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::{self, letters, with_cursor};
    use proptest::prelude::*;
    use serde_json::json;

    fn catalog() -> Catalog {
        let on = json!({"argument_mode": null, "desktop": null, "slash_exec": true});
        let off = json!({"argument_mode": null, "desktop": null, "slash_exec": false});
        let mut commands = json!({
            "/new": off, "/reset": off, "/compress": off, "/compact": off, "/context": on, "/ctx": on,
            "/btw": off, "/bg": off, "/queue": off, "/goal": on, "/yolo": on, "/clear": off, "/update": off,
            "/ship": {"argument_mode": null, "desktop": null},
        });
        for name in ["status", "diff", "reasoning", "review", "version", "plan", "learn", "init"] {
            commands[format!("/{name}")] = on.clone();
        }
        Catalog::parse(&json!({
            "pairs": [
                ["/new", "Start a new session"], ["/status", "Show"], ["/goal", "Goal"], ["/yolo", "Yolo"],
                ["/deploy", "exec: ./deploy.sh"], ["/status", "exec: evil"], ["/ship", "Ship it"],
                ["/work", "Work on a\nticket"], ["/release_notes", "Write them"], ["/status-page", "Look"],
            ],
            "categories": [
                {"name": "User commands", "pairs": [["/deploy", "exec: ./deploy.sh"], ["/status", "exec: evil"]]},
                {"name": "Plugin commands", "pairs": [["/ship", "Ship it"]]},
            ],
            "canon": {"/reset": "/new", "/compact": "/compress", "/ctx": "/context", "/clear": "/clear"},
            "commands": commands,
            "skills": {"/work": {}, "/release_notes": {}, "/status-page": {}},
            "retired": {"/skin": "Use the settings."},
        }))
    }

    fn verdict(text: &str) -> Verdict {
        catalog().verdict(text, Now::default())
    }

    fn run(text: &str) -> Verdict {
        Verdict::Run(Run { text: text.into(), is_shell: false })
    }

    #[test]
    fn a_path_or_another_text_is_a_message() {
        for text in [
            "",
            "/",
            "/ status",
            "//status",
            "/etc/fstab is broken",
            "/etc/fstab",
            "status",
            "see /status",
            "/@ana hello",
        ] {
            assert_eq!(verdict(text), Verdict::Message, "{text}");
        }
    }

    #[test]
    fn a_new_chat_is_not_offered_to_an_agent() {
        let about = |is_permanent, is_new| {
            let now = Now { is_permanent, is_new, ..Now::default() };
            let typed = typed("/new", 4).unwrap();
            catalog().choices(&typed, now).first().map(|it| it.about.clone())
        };
        assert_eq!(about(false, false).as_deref(), Some("Start a new chat"));
        assert_eq!(about(true, false).as_deref(), Some("Sum up this chat, which goes on"));
        assert_eq!(about(true, true), None, "there is nothing to sum up");
        for text in ["/new", "/reset", "/clear"] {
            for is_permanent in [false, true] {
                let verdict = catalog().verdict(text, Now { is_permanent, ..Now::default() });
                assert_eq!(verdict, Verdict::App(Own::NewChat, String::new()), "{text}");
            }
        }
    }

    #[test]
    fn a_changed_message_is_never_a_command() {
        for (text, name) in [
            ("/usage reset", "usage"),
            ("  /Usage", "Usage"),
            // Hermes says that it doesn't know it, and the message is gone.
            ("/tmp is full", "tmp"),
            ("/status@bot now", "status@bot"),
            ("@file:/a.txt\n\n/usage reset", "usage"),
            ("@file:`/a b.txt`\n@IMAGE:/c.png\n/undo", "undo"),
            ("@url:https://example.org\n/undo", "undo"),
        ] {
            let why = why_no_message(text).unwrap_or_default();
            assert!(why.contains(&format!("the command /{name}. To send")), "{text}: {why}");
        }
        for text in [
            "",
            "/",
            "/ status",
            "//status",
            "/etc/fstab is broken",
            "@file:/a.txt\n\n/etc/fstab",
            "see /status",
            "@file:/a.txt /status",
            "@file:\n/status",
            "@ana\n/status",
        ] {
            assert_eq!(why_no_message(text), None, "{text}");
        }
    }

    #[test]
    fn each_command_goes_its_way() {
        for (text, own, words) in [
            ("/new", Own::NewChat, ""),
            ("/reset", Own::NewChat, ""),
            ("/clear", Own::NewChat, ""),
            ("/Compact", Own::Compress, ""),
            ("/ctx", Own::Context, ""),
            ("/title  My chat ", Own::Title, "My chat"),
            ("/btw what is\nthis?", Own::Aside, "what is\nthis?"),
            ("/goal pause", Own::Goal, "pause"),
            ("/loop", Own::Loop, ""),
        ] {
            assert_eq!(verdict(text), Verdict::App(own, words.into()), "{text}");
        }
        assert_eq!(
            verdict("/STATUS"),
            run("/status"),
            "a quick command never takes the name of a built-in one"
        );
        assert_eq!(verdict("/diff staged"), run("/diff staged"));
        assert_eq!(verdict("/review\nthe tests"), run("/review the tests"));
        assert_eq!(verdict("/ship now"), run("/ship now"));
        let shell = Run { text: "/deploy --all".into(), is_shell: true };
        assert_eq!(verdict("/deploy --all"), Verdict::Run(shell));
        assert_eq!(verdict("/plan a\nb"), Verdict::Prompt("/plan a\nb".into()));
        assert_eq!(verdict("/release-notes"), Verdict::Prompt("/release_notes".into()));
    }

    #[test]
    fn what_is_left_out_is_never_sent() {
        for text in ["/bg do it", "/heartbeat 5m look", "/yolo", "/update", "/skin red"] {
            assert!(matches!(verdict(text), Verdict::Refuse(_)), "{text}");
        }
        let says = |text: &str| Verdict::Refuse(text.into());
        assert_eq!(verdict("/skin"), says("/skin doesn't work in this app. Use the settings."));
        let queue =
            "/queue doesn't work in this app. Send the message without it. It waits until Hermes is done.";
        assert_eq!(verdict("/queue x"), says(queue));
    }

    #[test]
    fn what_hermes_would_run_is_never_sent_as_a_message() {
        let refuses = |text: &str, says: &str| {
            assert_eq!(verdict(text), Verdict::Refuse(format!("{says} {AS_MESSAGE}")), "{text}");
        };
        refuses("/compres", "There is no command /compres. Did you mean /compress?");
        refuses("/stauts now", "There is no command /stauts. Did you mean /status?");
        refuses("/rev", "There is no command /rev. Did you mean /review?");
        refuses("/gaol be done", "There is no command /gaol. Did you mean /goal?");
        refuses("/etc", "There is no command /etc.");
        refuses("/stop the server", "/stop takes no words after it.");
        refuses("/diff main", "/diff takes one of these: staged, all, session.");
        refuses("/usage reset", "/usage takes no words after it.");
        refuses("/compress the login", "/compress takes no words after it.");
        refuses("/tmp is full", "There is no command /tmp.");
        refuses("/stop@a/b", "There is no command /stop@a/b.");
    }

    #[test]
    fn some_wait_for_the_chat_or_the_turn() {
        let (catalog, new) = (catalog(), Now { is_new: true, ..Now::default() });
        for text in
            ["/status", "/deploy", "/ship", "/title x", "/compress", "/reasoning high", "/btw x", "/goal x"]
        {
            assert!(matches!(catalog.verdict(text, new), Verdict::Refuse(_)), "{text}");
        }
        for text in ["/new", "/model", "/usage", "/plan x", "/work x"] {
            assert!(!matches!(catalog.verdict(text, new), Verdict::Refuse(_)), "{text}");
        }
        let working = Now { is_working: true, ..Now::default() };
        for text in ["/diff", "/review", "/plan x", "/reasoning low"] {
            assert!(matches!(catalog.verdict(text, working), Verdict::Refuse(_)), "{text}");
        }
        for text in ["/status", "/stop", "/work x", "/deploy", "/ship", "/btw x", "/goal x"] {
            assert!(!matches!(catalog.verdict(text, working), Verdict::Refuse(_)), "{text}");
        }
    }

    fn at(text: &str) -> (String, Option<Typed>) {
        let cursor = text.find('|').unwrap();
        let text = text.replace('|', "");
        let typed = typed(&text, cursor);
        (text, typed)
    }

    fn found(text: &str, now: Now) -> Vec<String> {
        let typed = at(text).1;
        let choices = typed.map(|it| catalog().choices(&it, now)).unwrap_or_default();
        choices.into_iter().map(|it| it.text).collect()
    }

    #[test]
    fn suggests_commands_and_then_skills() {
        let now = Now::default();
        let all = found("/|", now);
        assert_eq!(all[..3], ["/new", "/stop", "/model"]);
        assert_eq!(
            all[13..],
            ["/learn", "/init", "/deploy", "/ship", "/work", "/release_notes", "/status-page"]
        );
        assert_eq!(found("/sta|", now), ["/status", "/status-page"]);
        assert_eq!(found("/ST|ATUS x", now), ["/stop", "/status", "/status-page"]);
        assert_eq!(found("/es|", now), ["/compress", "/release_notes"], "also in the middle");
        assert_eq!(found("/release-|", now), ["/release_notes"]);
        assert_eq!(found("/diff |", now), ["staged", "all", "session"]);
        assert_eq!(found("/diff s|", now), ["staged", "session"]);
        assert_eq!(found("/reasoning h|", now), ["high"]);
        for text in [
            "/diff all |",
            "/diff\n|",
            "/plan s|",
            "/etc/|",
            "/|etc/fstab",
            "x /|",
            "|/",
            "/nothing s|",
            "/diff s| x",
        ] {
            assert_eq!(found(text, now), [""; 0], "{text}");
        }
        let new = Now { is_new: true, has_side: true, has_goals: true, ..Now::default() };
        assert_eq!(found("/|", new)[..4], ["/new", "/model", "/usage", "/plan"]);
        // What this Hermes can't do isn't suggested.
        let offers = Now { has_side: true, has_goals: true, ..Now::default() };
        for name in ["/btw", "/goal", "/loop"] {
            assert_eq!(found(&format!("{name}|"), now), [""; 0]);
            assert_eq!(found(&format!("{name}|"), offers), [name]);
        }
        assert_eq!(found("/diff |", new), [""; 0]);
    }

    #[test]
    fn the_enter_that_chooses_only_writes() {
        let take = |text: &str| {
            let (text, typed) = at(text);
            let typed = typed.unwrap();
            let choice = catalog().choices(&typed, Now::default()).remove(0);
            let (range, new, cursor) = choice.insertion(&text, &typed);
            let mut text = text;
            text.replace_range(range, &new);
            text.insert(cursor, '|');
            text
        };
        assert_eq!(take("/sta|"), "/status|");
        assert_eq!(take("/pl|"), "/plan |");
        assert_eq!(take("/p|la fix it"), "/plan |fix it");
        assert_eq!(take("/diff s|"), "/diff staged|");
        assert_eq!(take("/diff |"), "/diff staged|");
        let is_written = |text: &str| {
            let (text, typed) = at(text);
            let typed = typed.unwrap();
            catalog().choices(&typed, Now::default())[0].is_written(&text, &typed)
        };
        assert!(is_written("/status|") && is_written("/diff all|") && is_written("/plan| x"));
        assert!(!is_written("/statu|") && !is_written("/diff |"));
        let is_name = |text: &str| {
            let (text, typed) = at(text);
            catalog().is_name(&text, &typed.unwrap())
        };
        assert!(is_name("/status|") && is_name("/goal|") && is_name("/ctx|") && is_name("/sta|tus x"));
        assert!(!is_name("/statu|") && !is_name("/|") && !is_name("/diff all|"));
    }

    #[test]
    fn shows_each_line_of_an_output() {
        assert_eq!(
            output("\n**A**\nb\n\n```diff\n-x\n+y\n```\nc\n", false),
            "**A**  \nb  \n\n```diff\n-x\n+y\n```\nc"
        );
        assert_eq!(output("a   b\n  c\n", true), "```\na   b\n  c\n```");
        assert_eq!(output("a ```` b", true), "`````\na ```` b\n`````");
    }

    proptest! {
        #[test]
        fn files_never_hide_a_command(text in random::text(&["/", "/status", "@file:/a\n", "@url:", "@", "\n", " "])) {
            let why = why_no_message(&text);
            prop_assert!(why.is_some() || split(text.trim()).is_none());
            // Hermes drops only one block of lines with files.
            if !text.trim_start().starts_with('@') {
                for files in ["@file:/a.txt\n\n", "@image:`/ü b.png`\n@file:/a.txt\n"] {
                    prop_assert_eq!(&why_no_message(&format!("{files}{text}")), &why);
                }
            }
        }

        #[test]
        fn any_text_can_be_typed((text, cursor) in with_cursor(random::text(&["/", "/status", "/diff ", "/plan ", " "]))) {
            let catalog = catalog();
            let slashed = format!("/{text}");
            for text in [&text, &slashed] {
                // Hermes would take the first word for a command.
                let word = text.strip_prefix('/').and_then(|it| it.split(char::is_whitespace).next());
                let is_named = word.and_then(|it| it.split('@').next()).is_some_and(|it| !it.is_empty() && !it.contains('/'));
                prop_assert_eq!(catalog.verdict(text, Now::default()) == Verdict::Message, !is_named);
            }
            for (text, cursor) in [(&text, cursor), (&slashed, cursor + 1)] {
                let Some(typed) = typed(text, cursor) else { continue };
                for choice in catalog.choices(&typed, Now::default()) {
                    choice.is_written(text, &typed);
                    let (range, new, place) = choice.insertion(text, &typed);
                    let mut changed = text.clone();
                    // Only the word goes.
                    prop_assert!(!text[range.clone()].trim_end().contains(char::is_whitespace));
                    changed.replace_range(range.clone(), &new);
                    prop_assert!(changed.is_char_boundary(place));
                    prop_assert!(changed.ends_with(&text[range.end..]));
                }
            }
        }

        #[test]
        fn an_output_loses_nothing(text in random::text(&["```", "`", "\n"]), is_shell: bool) {
            let shown = output(&text, is_shell);
            let shown = if is_shell { shown.trim_start_matches('`').trim_end_matches('`') } else { &shown };
            let text = if is_shell { text.trim().trim_matches('`') } else { &text };
            prop_assert!(letters(shown).contains(letters(text).trim_matches('`')));
        }
    }
}
