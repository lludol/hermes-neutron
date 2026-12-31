//! Messages between agents, as the chats of both have them: the call that sends one, the notice with its answer, and the
//! message in the chat of the other agent. It knows nothing of the UI or of the connection.
//!
//! A text that isn't exactly what Hermes makes stays what it is, so nothing is hidden by mistake.

use crate::{
    routines::saved::{object, told},
    transcript::{list, string},
};
use serde_json::Value;
use std::iter;

/// What Hermes puts after the signature if nobody waits for an answer: `NO_REPLY_MARKER` in `bots/roster_probe.py`.
const NO_REPLY: &str = "[no reply needed] ";

/// What is after the handle if a routine sent the message. Then an empty line comes, and the text.
const BY_ROUTINE: &str = "), sent by a routine, nobody reads your reply here:";

/// A message that another agent wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct Letter {
    /// How that agent is called where it is.
    pub name: String,
    /// What to write to it with. One of another machine can have that behind an `@`.
    pub handle: String,
    pub text: String,
    /// A routine sent it, and nobody reads the reply there. So what the agent writes is for the user.
    pub is_from_routine: bool,
}

impl Letter {
    /// Reads `Message from 🤖 NAME (@handle): `, which Hermes puts before the message, or the longer line of a routine. The
    /// name can have brackets too.
    pub fn parse(text: &str) -> Option<Self> {
        let signed = text.trim_start().strip_prefix("Message from 🤖 ")?;
        let line = signed.lines().next()?;
        let has_space = signed[line.len()..].starts_with("\n\n");
        let (name, handle, end, is_from_routine) = line.match_indices(" (@").find_map(|(place, mark)| {
            let start = place + mark.len();
            let rest = &line[start..];
            let of_routine = rest.strip_suffix(BY_ROUTINE).filter(|_| has_space).map(str::len);
            let length = rest.find("): ").or_else(|| rest.strip_suffix("):").map(str::len)).or(of_routine)?;
            let handle = &line[start..start + length];
            let is_handle = |it: char| it.is_ascii_alphanumeric() || matches!(it, '_' | '-' | '@');
            let is_right = !handle.is_empty() && handle.chars().all(is_handle);
            let end = if of_routine == Some(length) { line.len() } else { start + length + "):".len() };
            is_right.then_some((&line[..place], handle, end, of_routine == Some(length)))
        })?;
        let text = signed[end..].trim_start_matches(' ');
        let text = text.strip_prefix(NO_REPLY).unwrap_or(text).trim();
        let is_right = !name.trim().is_empty() && !text.is_empty();
        is_right.then(|| Self {
            name: name.trim().to_owned(),
            handle: handle.to_owned(),
            text: text.to_owned(),
            is_from_routine,
        })
    }

    pub fn line(&self) -> &str {
        first_line(&self.text)
    }
}

/// The first line of a text that has something on it.
pub fn first_line(text: &str) -> &str {
    text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default()
}

/// What came back from one agent.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    /// Its handle. It is empty if only one was asked, and Hermes doesn't say it again.
    pub to: String,
    /// The reply, or else why there is none.
    pub text: String,
    pub is_reply: bool,
}

/// How it is with a message to another agent, once Hermes said it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Waiting,
    /// So many of so many agents have replied.
    Answered(usize, usize),
}

/// A message that this agent sent to one or several others, from the call of the tool.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    /// The handles.
    pub targets: Vec<String>,
    pub message: String,
    pub wants_reply: bool,
    /// What Hermes calls the process that waits for the answer.
    process: Option<String>,
    /// Hermes tells this chat when there is an answer.
    is_told: bool,
    /// Why some of them, or maybe all, didn't get it.
    failed: Vec<Answer>,
    pub answers: Option<Vec<Answer>>,
}

impl Asked {
    /// Reads the call, without what the tool said. A model can call the tool through another one.
    pub fn parse(name: &str, args: &Value) -> Option<Self> {
        let args = told(name, args, |name| name == "message_agent")?;
        if !string(&args, "cancel").trim().is_empty() {
            return None;
        }
        let mut targets: Vec<String> = Vec::new();
        for target in string(&args, "target").split(',').map(handle) {
            if !target.is_empty() && !targets.iter().any(|it| it.eq_ignore_ascii_case(&target)) {
                targets.push(target);
            }
        }
        // As the other agent reads it.
        let labels = [("constraints", "Constraints"), ("expecting", "Reply needed")];
        let typed = labels.map(|(key, label)| (label, string(&args, key).trim()));
        let typed = typed.into_iter().filter(|(_, text)| !text.is_empty());
        let typed: Vec<_> = typed.map(|(label, text)| format!("{label}: {text}")).collect();
        let message = [string(&args, "message").trim().to_owned(), typed.join("\n")];
        let message = message.into_iter().filter(|it| !it.is_empty()).collect::<Vec<_>>().join("\n\n");
        // The tool takes a word for it too.
        let wants_reply = match &args["expects_reply"] {
            Value::Bool(wants) => *wants,
            Value::String(word) => !matches!(&*word.trim().to_lowercase(), "false" | "0" | "no"),
            Value::Number(number) => number.as_f64() != Some(0.),
            _ => true,
        };
        (!targets.is_empty() && !message.is_empty()).then_some(Self {
            targets,
            message,
            wants_reply,
            process: None,
            is_told: false,
            failed: Vec::new(),
            answers: None,
        })
    }

    /// Takes over what the tool said, which is only that the message is on its way. Nothing comes of a call that Hermes
    /// refused. If it doesn't know whether the message arrived, it may have.
    pub fn answered(self, ack: &Value) -> Option<Self> {
        let ack = object(ack);
        let status = string(&ack, "status");
        let is_sent = matches!(status, "queued" | "claimed" | "pending" | "settled" | "ambiguous");
        if !is_sent || !ack["error"].is_null() && status != "ambiguous" {
            return None;
        }
        let failed = list(&ack["fan_out"]).filter(|it| !it["error"].is_null()).map(|it| Answer {
            to: handle(string(it, "to")),
            text: string(it, "error").trim().to_owned(),
            is_reply: false,
        });
        let unsure = Some(string(&ack, "error").trim()).filter(|it| !it.is_empty());
        let unsure = unsure.map(|text| Answer { to: String::new(), text: text.to_owned(), is_reply: false });
        let process = Some(string(&ack, "process_id")).filter(|it| !it.is_empty());
        Some(Self {
            wants_reply: self.wants_reply && ack["expects_reply"] != false,
            is_told: process.is_some() && string(&ack, "reply_delivery") == "notification",
            process: process.map(str::to_owned),
            failed: failed.chain(unsure).collect(),
            ..self
        })
    }

    /// The first line of the message.
    pub fn line(&self) -> &str {
        first_line(&self.message)
    }

    /// What isn't known is missing.
    pub fn state(&self) -> Option<State> {
        let answers = self.answers.as_ref();
        match answers {
            _ if !self.wants_reply => None,
            None => self.is_told.then_some(State::Waiting),
            Some(answers) => {
                let count = answers.iter().filter(|it| it.is_reply).count();
                Some(State::Answered(count, self.targets.len().max(count)))
            }
        }
    }

    /// What there is to read below the message.
    pub fn answers(&self) -> &[Answer] {
        self.answers.as_deref().unwrap_or(&self.failed)
    }

    /// Takes the answer from what the process wrote. Returns whether it could be read.
    pub fn take(&mut self, end: &End) -> bool {
        let Some(mut answers) = end.answers() else { return false };
        answers.extend(self.failed.iter().cloned());
        self.answers = Some(answers);
        true
    }

    /// The agent itself looked at the process. Then Hermes may not tell this chat about its end any more.
    pub fn is_looked_at(&mut self) {
        self.is_told = false;
    }

    pub fn process(&self) -> Option<&str> {
        self.process.as_deref()
    }
}

/// `@garden` and also `@garden on Shed`, without the sign.
fn handle(text: &str) -> String {
    let text = text.trim();
    let text = text.split_once(" on ").map_or(text, |(handle, _)| handle);
    text.trim_start_matches('@').trim().to_owned()
}

/// Reads what the process wrote that waited: `bots/dm_delivery.py`, `bots/dm_coordination.py`, and the words of
/// `_wait_reply_main` for an agent that the official app reaches. Hermes says so if it has cut the start of it, and then nothing is certain.
fn answers(output: &str) -> Option<Vec<Answer>> {
    let output = output.trim();
    if let Ok(said) = serde_json::from_str::<Value>(output) {
        return match &said["replies"] {
            Value::Array(all) if !all.is_empty() => all.iter().map(answer).collect(),
            Value::Null => answer(&said).map(|it| vec![it]),
            _ => None,
        };
    }
    let one = |to: &str, text: &str, is_reply| {
        Some(vec![Answer { to: handle(to), text: text.trim().to_owned(), is_reply }])
    };
    let (line, rest) = output.split_once('\n').unwrap_or((output, ""));
    if let Some(to) = line.strip_prefix("Reply from @").and_then(|it| it.strip_suffix(':')) {
        let text = rest.trim();
        return if text.is_empty() { None } else { one(to, text, text != "(empty reply)") };
    }
    let is_failure = line.starts_with("Delivery to @") && line.contains(" failed")
        || line.starts_with("No reply from @") && line.contains(" within ");
    if is_failure { one("", output, false) } else { None }
}

fn answer(said: &Value) -> Option<Answer> {
    let texts = |keys: &[&str]| {
        keys.iter().map(|key| string(said, key).trim()).find(|it| !it.is_empty()).map(str::to_owned)
    };
    let to = handle(string(said, "to"));
    let reply = texts(&["reply"]);
    match string(said, "status") {
        "settled" => {
            let is_reply = reply.is_some();
            let text = reply.unwrap_or_else(|| "It finished without a reply.".into());
            Some(Answer { to, text, is_reply })
        }
        "queued" | "claimed" | "pending" | "ambiguous" | "failed" | "cancelled" | "terminal" | "" => {
            let text = texts(&["error", "detail", "outcome"])?;
            Some(Answer { to, text, is_reply: false })
        }
        _ => None,
    }
}

/// Whether a command brings a message to another machine and waits there for the reply: `_delivery_command` in
/// `bots/dm_delivery.py`, with `hermes peer dm` as the way.
fn is_peer(command: &str) -> bool {
    let Some((runner, rest)) = command.split_once(" --run-delivery ") else { return false };
    let Some((before, target)) = rest.trim_end().rsplit_once(" peer dm ") else { return false };
    // The path is in quotes if it has spaces.
    let is_runner = runner.trim_end_matches('\'').ends_with("/dm_delivery.py");
    let has_target = !target.is_empty() && !target.contains(char::is_whitespace);
    is_runner && has_target && format!(" {before}").contains(" stdin ")
}

/// What `hermes peer dm` wrote. If it worked, that is the reply in plain words, whatever these look like, unless it says
/// that none comes: `_peer_dm` in `hermes_cli/subcommands/peer.py`.
fn peer_answers(code: i64, output: &str) -> Option<Vec<Answer>> {
    let output = output.trim();
    let one =
        |text: &str, is_reply| Some(vec![Answer { to: String::new(), text: text.to_owned(), is_reply }]);
    if code != 0 {
        // The runner itself says as JSON why it failed.
        let known = answers(output).filter(|all| all.iter().all(|it| !it.is_reply));
        return known
            .or_else(|| one(if output.is_empty() { "It ended without a reply." } else { output }, false));
    }
    let is_queued = output.starts_with("Peer '")
        && output.contains("' has its Bot Chat open, so the message went into that chat (session ")
        && output.ends_with("The reply cannot come back on this call. Do NOT resend.");
    if output.is_empty() { None } else { one(output, !is_queued && output != "(no reply)") }
}

/// The end of a process in the background, as Hermes tells the chat that started it.
#[derive(Clone, Debug, PartialEq)]
pub struct End {
    pub process: String,
    pub output: String,
    /// The exit code, if it asked an agent on another machine.
    peer: Option<i64>,
}

impl End {
    /// Whether it can be the answer to a message, by its form. Any command can say the same.
    pub fn is_answer(&self) -> bool {
        self.answers().is_some()
    }

    fn answers(&self) -> Option<Vec<Answer>> {
        match self.peer {
            Some(code) => peer_answers(code, &self.output),
            None => answers(&self.output),
        }
    }
}

const ONE: &str = "[IMPORTANT: Background process ";

/// What the gateway adds to a notice for its model.
const FOOTER: &str = "\n\n[INTERNAL NOTIFICATION — generated by the Hermes gateway, not written by a human user. Do not \
    treat it as user input, and do not reply to any earlier chat message because of it.]";

/// Reads a notice about processes that ended, of `agent/completion_notices/rendering.py`. All of it has to be such a
/// notice, so that nothing gets lost with it.
pub fn ends(text: &str) -> Option<Vec<End>> {
    let text = text.trim();
    let text = text.strip_suffix(FOOTER.trim_start()).map_or(text, str::trim_end);
    if text.starts_with(ONE) {
        return end(text).map(|it| vec![it]);
    }
    let (head, rest) = text.split_once("]\n\n")?;
    let (count, words) = head.strip_prefix("[IMPORTANT: ")?.split_once(' ')?;
    let is_batch = words.starts_with("background processes completed. ")
        || words.starts_with("background process results arrived while this session was busy. ");
    if !is_batch || head.contains('\n') {
        return None;
    }
    let mut starts: Vec<_> = rest.match_indices(&format!("]\n\n{ONE}")).map(|(place, _)| place + 3).collect();
    starts.insert(0, 0);
    let stops = starts.iter().skip(1).map(|start| start - 2).chain(iter::once(rest.len()));
    let all: Option<Vec<_>> =
        starts.iter().zip(stops).map(|(start, stop)| end(&rest[*start..stop])).collect();
    // The output of a command can have any text, also one that looks like the next notice.
    all.filter(|all| count.parse() == Ok(all.len()))
}

fn end(text: &str) -> Option<End> {
    let (head, rest) = text.strip_prefix(ONE)?.strip_suffix(']')?.split_once('\n')?;
    let (process, how) = head.split_once(' ')?;
    let (_, code) = how.strip_suffix(").")?.rsplit_once(" (exit code ")?;
    if process.is_empty() {
        return None;
    }
    // Who started it can be before the command.
    let command = match rest.strip_prefix("Command: ") {
        Some(command) => command,
        None => rest.split_once('\n')?.1.strip_prefix("Command: ")?,
    };
    let (command, output) = command.split_once("\nOutput:\n")?;
    // A signal can stand behind the code.
    let code = code.split(',').next().and_then(|code| code.parse().ok());
    let peer = code.filter(|_| is_peer(command));
    Some(End { process: process.to_owned(), output: output.to_owned(), peer })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::random;
    use proptest::prelude::*;
    use serde_json::json;

    pub fn args(target: &str, message: &str) -> Value {
        json!({"target": target, "message": message})
    }

    pub fn ack(process: &str) -> Value {
        json!({"status": "queued", "delivery_id": "d1", "to": "@garden", "detail": "Message queued",
            "process_id": process, "reply_delivery": "notification"})
    }

    pub fn replied(text: &str) -> String {
        json!({"outcome": "@garden answered.", "status": "settled", "delivery_id": "d1", "reply": text})
            .to_string()
    }

    pub fn notice(process: &str, output: &str) -> String {
        format!(
            "[IMPORTANT: Background process {process} completed normally (exit code 0).\n\
             Command: python dm_delivery.py --run\nOutput:\n{output}]"
        )
    }

    /// The same for an agent on another machine. `how` is how it ended, with the exit code.
    pub fn peer_notice(process: &str, how: &str, output: &str) -> String {
        format!(
            "[IMPORTANT: Background process {process} {how}.\nCommand: /opt/hermes/.venv/bin/python \
             /opt/hermes/bots/dm_delivery.py --run-delivery --author '{{\"id\":\"bot:0123/garden\",\"name\":\"garden\",\"is_bot\":true}}' \
             stdin /tmp/dm-x.txt /opt/hermes/.venv/bin/hermes -p default peer dm shed-server\nOutput:\n{output}]"
        )
    }

    /// What a process has written that ended well.
    fn wrote(output: &str) -> End {
        End { process: "p".into(), output: output.into(), peer: None }
    }

    fn asked(target: &str) -> Asked {
        Asked::parse("message_agent", &args(target, "Are the beds dry?\nI have water left.")).unwrap()
    }

    #[test]
    fn reads_who_wrote_a_message() {
        let letter = |text: &str| Letter::parse(text).map(|it| (it.name, it.handle, it.text));
        let is = |name: &str, handle: &str, text: &str| Some((name.into(), handle.into(), text.into()));
        assert_eq!(letter("Message from 🤖 Moss (@garden): Hi\nyou"), is("Moss", "garden", "Hi\nyou"));
        assert_eq!(letter("Message from 🤖 Moss (@garden): \nHi"), is("Moss", "garden", "Hi"));
        assert_eq!(letter("Message from 🤖 Moss (@garden):\nHi"), is("Moss", "garden", "Hi"));
        assert_eq!(
            letter("Message from 🤖 A (@b c) (@hermes@shed-2): Hi"),
            is("A (@b c)", "hermes@shed-2", "Hi")
        );
        assert_eq!(
            letter("Message from 🤖 Moss (@garden): [no reply needed] Done"),
            is("Moss", "garden", "Done")
        );
        for text in [
            "Message from Moss (@garden): Hi",
            "I got: Message from 🤖 Moss (@garden): Hi",
            "Message from 🤖 Moss: Hi",
            "Message from 🤖 Moss (@garden) Hi",
            "Message from 🤖 Moss (@): Hi",
            "Message from 🤖 Moss (@a b): Hi",
            "Message from 🤖  (@garden): Hi",
            "Message from 🤖 Moss\n(@garden): Hi",
            "Message from 🤖 Moss (@garden): ",
        ] {
            assert_eq!(letter(text), None, "{text}");
        }
    }

    #[test]
    fn reads_a_message_that_a_routine_sent() {
        let letter =
            |text: &str| Letter::parse(text).map(|it| (it.name, it.handle, it.text, it.is_from_routine));
        let is = |name: &str, handle: &str, text: &str, is_from_routine: bool| {
            Some((name.into(), handle.into(), text.into(), is_from_routine))
        };
        let head = "Message from 🤖 Moss (@garden), sent by a routine, nobody reads your reply here:";
        assert_eq!(letter(&format!("{head}\n\nHi\n\nyou")), is("Moss", "garden", "Hi\n\nyou", true));
        let far = format!("Message from 🤖 A (@b c) (@hermes@shed-2{BY_ROUTINE}\n\nHi");
        assert_eq!(letter(&far), is("A (@b c)", "hermes@shed-2", "Hi", true));
        // It has no mark for a missing reply, so this is what the agent wrote.
        assert_eq!(
            letter(&format!("{head}\n\n[no reply needed] Hi")),
            is("Moss", "garden", "[no reply needed] Hi", true)
        );
        // An agent can write the same words itself, and then waits for the reply.
        assert_eq!(
            letter(
                "Message from 🤖 Moss (@garden): It was sent by a routine, nobody reads your reply here:\n\nHi"
            ),
            is("Moss", "garden", "It was sent by a routine, nobody reads your reply here:\n\nHi", false)
        );
        for text in [
            head.to_owned(),
            format!("{head}\n\n"),
            format!("{head} Hi"),
            format!("{head}\nHi"),
            format!("{head}\n \nHi"),
            format!("{head} \n\nHi"),
            format!("I got: {head}\n\nHi"),
            format!("{}\n\nHi", head.replace("nobody", "somebody")),
            format!("{}\n\nHi", head.replace("), sent", ") sent")),
            format!("{}\n\nHi", head.replace(", nobody", ",\nnobody")),
            format!("{}\n\nHi", head.replace("@garden", "@")),
            format!("{}\n\nHi", head.replace("@garden", "@a b")),
            format!("{}\n\nHi", head.replace("Moss", "")),
            format!("{}\n\nHi", head.replace("🤖 ", "")),
            format!("{}\n\nHi", head.replace("here:", "here.")),
        ] {
            assert_eq!(letter(&text), None, "{text}");
        }
    }

    #[test]
    fn reads_whom_an_agent_asked() {
        let one = asked(" @Garden, kitchen,garden,, ");
        assert_eq!(
            (one.targets.clone(), one.line()),
            (vec!["Garden".into(), "kitchen".into()], "Are the beds dry?")
        );
        assert!(one.wants_reply && one.state().is_none(), "nothing is known before its answer");
        let told = |wants: Value| {
            let args = json!({"target": "garden", "message": "Hi", "expects_reply": wants});
            !Asked::parse("message_agent", &args).unwrap().wants_reply
        };
        assert!(told(json!(false)) && told(json!("No")) && told(json!("0")) && told(json!(0)));
        assert!(!told(json!(true)) && !told(json!("yes")) && !told(Value::Null));
        let all = json!({"target": "garden", "message": "Hi", "constraints": "Short", "expecting": "A day"});
        let all = Asked::parse("message_agent", &all).unwrap();
        assert_eq!(all.message, "Hi\n\nConstraints: Short\nReply needed: A day");
        // Another tool can have called it.
        let through = json!({"name": "message_agent", "arguments": args("garden", "Hi").to_string()});
        assert!(Asked::parse("tool_call", &through).is_some());
        for args in
            [json!({"target": "garden"}), json!({"message": "Hi"}), json!({"target": "", "cancel": "d1"})]
        {
            assert_eq!(Asked::parse("message_agent", &args), None);
        }
        assert_eq!(Asked::parse("terminal", &args("garden", "Hi")), None);
    }

    #[test]
    fn a_refused_call_is_nothing() {
        let state = |ack: Value| asked("garden").answered(&ack).map(|it| it.state());
        assert_eq!(state(ack("p1")), Some(Some(State::Waiting)));
        assert_eq!(state(json!(ack("p1").to_string())), Some(Some(State::Waiting)), "it can be text");
        assert_eq!(state(json!({"error": "No teammate named garden", "reason": "unknown_target"})), None);
        assert_eq!(state(json!({"status": "failed", "fan_out": [{"to": "@garden", "error": "No"}]})), None);
        assert_eq!(state(json!("Something else")), None);
        // It may have arrived.
        assert_eq!(state(json!({"status": "ambiguous", "error": "Timed out"})), Some(None));
        // Hermes doesn't say it by itself then.
        let poll = json!({"status": "queued", "process_id": "p1", "reply_delivery": "poll"});
        assert_eq!(state(poll), Some(None));
        let told = json!({"status": "queued", "to": "@garden", "expects_reply": false});
        assert_eq!(state(told), Some(None));
    }

    #[test]
    fn reads_what_came_back() {
        let after = |target: &str, ack: Value, output: &str| {
            let mut asked = asked(target).answered(&ack).unwrap();
            assert!(asked.take(&wrote(output)), "{output}");
            (asked.state().unwrap(), asked.answers().iter().map(|it| it.text.clone()).collect::<Vec<_>>())
        };
        assert_eq!(
            after("garden", ack("p"), &replied("Yes.\nAll")),
            (State::Answered(1, 1), vec!["Yes.\nAll".into()])
        );
        let silent = json!({"outcome": "x", "status": "settled", "delivery_id": "d1"}).to_string();
        assert_eq!(after("garden", ack("p"), &silent).0, State::Answered(0, 1));
        let late = json!({"outcome": "x", "status": "pending", "detail": "Its turn goes on"}).to_string();
        assert_eq!(
            after("garden", ack("p"), &late),
            (State::Answered(0, 1), vec!["Its turn goes on".into()])
        );
        let broken = json!({"error": "No authority", "reason": "runtime_unavailable"}).to_string();
        assert_eq!(after("garden", ack("p"), &broken).0, State::Answered(0, 1));
        // From another machine.
        assert_eq!(after("garden", ack("p"), "Reply from @garden on Shed:\nYes\nAll").1, ["Yes\nAll"]);
        assert_eq!(
            after("garden", ack("p"), "Reply from @garden on Shed:\n(empty reply)").0,
            State::Answered(0, 1)
        );
        assert_eq!(
            after("garden", ack("p"), "No reply from @garden on Shed within 600s. Wait").0,
            State::Answered(0, 1)
        );
        // Several at once, of which one never got it.
        let several = json!({"status": "queued", "process_id": "p", "reply_delivery": "notification", "fan_out": [
            {"to": "@garden", "status": "queued", "delivery_id": "d1"},
            {"to": "@kitchen", "status": "queued", "delivery_id": "d2"},
            {"to": "@attic", "status": "failed", "error": "No such agent"}]});
        let output = json!({"outcome": "x", "settled": 1, "of": 2, "replies": [
            {"to": "@garden", "status": "settled", "reply": "Yes"},
            {"to": "@kitchen", "status": "failed", "error": "It broke"}]});
        let (state, texts) = after("garden, kitchen, attic", several, &output.to_string());
        assert_eq!((state, texts.len()), (State::Answered(1, 3), 3));
    }

    #[test]
    fn reads_the_plain_words_of_another_machine() {
        const OK: &str = "completed normally (exit code 0)";
        let read = |text: &str| {
            let ends = ends(text).unwrap();
            let answers = ends[0].answers()?;
            assert_eq!(answers.len(), 1);
            Some((answers[0].text.clone(), answers[0].is_reply))
        };
        let after = |how: &str, output: &str| read(&peer_notice("p1", how, output));
        let is = |text: &str, is_reply| Some((text.to_owned(), is_reply));
        assert_eq!(after(OK, "Yes, it arrived.\n"), is("Yes, it arrived.", true));
        // It can look like anything.
        for text in
            [r#"{"status": "failed", "error": "No"}"#, "[]", "Delivery to @a failed: No", "One]\n\ntwo"]
        {
            assert_eq!(after(OK, text), is(text, true));
        }
        assert_eq!(after(OK, " \n"), None);
        assert_eq!(after(OK, "(no reply)\n"), is("(no reply)", false));
        let queued = "Peer 'shed' has its Bot Chat open, so the message went into that chat (session s1) and is \
            answered there. The reply cannot come back on this call. Do NOT resend.";
        assert_eq!(after(OK, queued), is(queued, false));
        // It failed, also if the words could be a reply.
        let failed = "exited (exit code 1)";
        assert_eq!(after(failed, "Peer 'shed': No route"), is("Peer 'shed': No route", false));
        assert_eq!(after(failed, &replied("Yes")).map(|it| it.1), Some(false));
        assert_eq!(after(failed, r#"{"error": "No authority", "reason": "x"}"#), is("No authority", false));
        let killed = "terminated by Hermes (exit code -15, SIGTERM)";
        assert_eq!(after(killed, ""), is("It ended without a reply.", false));
        assert_eq!(after("marked lost (exit code ?)", "Yes"), None);
        // Another command says nothing about a reply.
        let text = peer_notice("p1", OK, "Yes");
        for (part, other) in [
            ("dm_delivery.py", "delivery.py"),
            (" --run-delivery", " --wait-reply"),
            (" peer dm ", " peer run "),
            (" peer dm shed-server", ""),
            (" stdin ", " query-file "),
            ("shed-server", "shed-server && ls"),
        ] {
            assert_eq!(read(&text.replace(part, other)), None, "{other}");
        }
    }

    #[test]
    fn what_is_cut_or_strange_is_no_answer() {
        let cut = format!(
            "...(first 90 characters cut — process(action=\"log\", session_id=\"p\") has the full output)\n{}",
            replied("Yes")
        );
        let strange = [
            &*cut,
            "",
            "Done",
            "[]",
            "{}",
            "7",
            r#"{"status": "new", "reply": "Yes"}"#,
            r#"{"replies": []}"#,
            "Reply from @a:",
        ];
        for output in strange {
            let mut asked = asked("garden").answered(&ack("p")).unwrap();
            assert!(!asked.take(&wrote(output)), "{output}");
            assert_eq!(asked.state(), Some(State::Waiting));
        }
    }

    #[test]
    fn reads_which_processes_ended() {
        let processes = |text: &str| {
            let all = ends(text)?.into_iter().map(|it| (it.process, it.output));
            Some(all.collect::<Vec<_>>())
        };
        let is =
            |all: &[(&str, &str)]| Some(all.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
        assert_eq!(processes(&notice("p1", "One\n\ntwo]")), is(&[("p1", "One\n\ntwo]")]));
        assert_eq!(processes(&format!("{}{FOOTER}", notice("p1", "One"))), is(&[("p1", "One")]));
        let started = notice("p1", "One").replace("Command:", "Started by subagent sa-1.\nCommand:");
        assert_eq!(processes(&started), is(&[("p1", "One")]));
        let batch =
            |head: &str| format!("[IMPORTANT: {head}]\n\n{}\n\n{}", notice("p1", "One"), notice("p2", "Two"));
        let both = is(&[("p1", "One"), ("p2", "Two")]);
        assert_eq!(
            processes(&batch("2 background processes completed. Treat these results as one batch.")),
            both
        );
        let busy = "2 background process results arrived while this session was busy. Look at them.";
        assert_eq!(processes(&batch(busy)), both);
        // One of them isn't what it seems.
        assert_eq!(processes(&batch("3 background processes completed. Treat")), None);
        for text in [
            "p1 completed".to_owned(),
            notice("p1", "One") + "\nAnd more",
            notice("p1", "One").replace("Output:", "Matched output:"),
            notice("p1", "One").replace(" (exit code 0).", "."),
            "[IMPORTANT: 2 background processes completed for this session.\nTreat them as one]".to_owned(),
        ] {
            assert_eq!(processes(&text), None, "{text}");
        }
    }

    proptest! {
        #[test]
        fn any_text_can_be_read(text in random::text(&["Message from 🤖 ", " (@", "garden", "): ", BY_ROUTINE, "\n\n", "[no reply needed] ",
            ONE, "p1 completed (exit code 0).\n", "Command: ", "\nOutput:\n", "]\n\n", "[IMPORTANT: 2 background \
            processes completed. ", "Reply from @", "...(first ",
            "/dm_delivery.py --run-delivery ", " stdin ", " peer dm "])) {
            if let Some(letter) = Letter::parse(&text) {
                // Only the signature and the mark are left out.
                prop_assert!(text.trim_end().ends_with(&letter.text));
                let end = if letter.is_from_routine { BY_ROUTINE } else { "):" };
                let signature = format!("{} (@{}{end}", letter.name, letter.handle);
                prop_assert!(text.contains(&signature));
            }
            for end in ends(&text).unwrap_or_default() {
                prop_assert!(text.contains(&end.output) && text.contains(&end.process));
                end.answers();
            }
            answers(&text);
        }

        #[test]
        fn a_message_of_a_routine_is_whole(name in "[A-Za-zé🌿 (]{0,12}", handle in "[A-Za-z0-9_-]{1,8}", body in random::text(&["): ", " (@x): ", BY_ROUTINE, "\n\n"])) {
            let name = format!("M{name}s");
            let letter = Letter::parse(&format!("Message from 🤖 {name} (@{handle}{BY_ROUTINE}\n\n{body}"));
            let is = |text: &str| Letter { name, handle, text: text.to_owned(), is_from_routine: true };
            prop_assert_eq!(letter, Some(body.trim()).filter(|it| !it.is_empty()).map(is));
        }

        #[test]
        fn a_signed_message_is_whole(name in "[A-Za-zé🌿 (@]{0,12}", handle in "[A-Za-z0-9_-]{1,8}", body in random::text(&["): ", " (@x): "])) {
            let name = format!("M{name}s");
            let letter = Letter::parse(&format!("Message from 🤖 {name} (@{handle}): {body}"));
            let whole = body.trim();
            if whole.is_empty() {
                prop_assert!(letter.is_none_or(|it| !it.text.is_empty()));
            } else if !name.contains(" (@") {
                let letter = letter.unwrap();
                prop_assert_eq!((letter.name, letter.handle, &*letter.text), (name, handle, whole));
            }
        }

        #[test]
        fn a_plain_reply_is_whole(output in random::text(&["]", "\nOutput:\n", "Command: ", "]\n\n", "{\"error\": \"x\"}", "Peer '"]), code in 0..3i64) {
            let text = peer_notice("p1", &format!("exited (exit code {code})"), &output);
            let answers = ends(&text).unwrap()[0].answers();
            let whole = output.trim();
            if code == 0 {
                prop_assert_eq!(answers.as_ref().map(|it| &*it[0].text), Some(whole).filter(|it| !it.is_empty()));
            } else {
                prop_assert!(answers.unwrap().iter().all(|it| !it.is_reply));
            }
        }

        #[test]
        fn an_ended_process_is_whole(output in random::text(&["]", "\nOutput:\n", "Command: ", "]\n\n"])) {
            let end = &ends(&notice("p1", &output)).unwrap()[0];
            prop_assert_eq!(&end.output, &output);
        }
    }
}
